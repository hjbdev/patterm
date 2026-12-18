//! The background-task drawer's output (`IntegratedTaskDrawer.vue`): a paged subagent
//! transcript, a shell's text tail, a workflow run or a swarm board, read from
//! `GET /api/agents/{process}/tasks/{task}/output` and refreshed every two seconds while the
//! task runs. Workflow agents and board members drill into their own output; the drawer keeps
//! the trail as breadcrumbs.
//!
//! Every read carries a fresh token. Opening, drilling, switching threads or a new process
//! drops the token, so a reply for the previous target never lands on the next one.

use patterm_protocol::conversation::{Task, TaskOutput, TaskStatus};
use serde::Deserialize;
use serde_json::Value;

use super::conversation::task_active;
use super::types::{ChatRow, ConnState, SessionEntry};
use super::{AppState, Tab, url_encode_component, uuid};
use crate::net::NetCommand;

/// Vue `POLL_MS`: a running task's output file grows between reads; the server answers
/// `unchanged` for a file it already sent, so a short interval stays cheap.
pub const POLL_S: f64 = 2.0;

/// A task the drawer drilled into from a workflow agent or a board member.
#[derive(Clone, Debug, PartialEq)]
pub struct DrillTarget {
    pub id: String,
    pub label: String,
    pub kind: Option<String>,
    pub status: Option<TaskStatus>,
    /// The agent or member already finished: its output stops refreshing.
    pub terminal: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    Transcript,
    Text,
    Workflow,
    Board,
    Missing,
}

/// A native child selected over its parent conversation. The captured process pins the
/// selection to one host generation: a replaced process or another session makes it stale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeAgentSelection {
    pub session_id: String,
    pub task_id: String,
    pub process_id: String,
}

/// The target the drawer heads, as `currentTarget` gives it.
#[derive(Clone, Debug)]
pub struct Target {
    pub id: String,
    pub label: String,
    pub kind: Option<String>,
    pub status: TaskStatus,
}

#[derive(Default)]
pub struct TaskDrawer {
    /// The root task as last seen: a finished task can leave the snapshot while it is open.
    pub task: Option<Task>,
    pub stack: Vec<DrillTarget>,
    pub format: Option<OutputFormat>,
    pub rows: Vec<ChatRow>,
    pub workflow: Option<Workflow>,
    pub board: Option<Board>,
    pub text: String,
    pub truncated: bool,
    /// The page before the oldest row shown. Only the first transcript read sets it, so a
    /// newer page moving on never leaves a gap.
    pub older_cursor: Option<String>,
    pub older_error: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    version: Option<String>,
    /// The process and target id the loaded output belongs to.
    process: Option<String>,
    target: Option<String>,
    /// Tokens of the reads in flight; a reply carrying another token is stale.
    pub(crate) read: Option<String>,
    pub(crate) older: Option<String>,
    was_active: Option<bool>,
    next_read_at: Option<f64>,
}

impl TaskDrawer {
    pub fn loading_older(&self) -> bool {
        self.older.is_some()
    }

    fn clear_output(&mut self) {
        let keep_task = self.task.take();
        let stack = std::mem::take(&mut self.stack);
        *self = Self {
            task: keep_task,
            stack,
            ..Self::default()
        };
    }
}

// ---------------------------------------------------------------------------
// Workflow and board shapes (`IntegratedWorkflowOutput`, `IntegratedBoardOutput`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkflowPhase {
    pub index: f64,
    pub title: String,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkflowAgent {
    pub id: String,
    pub label: String,
    pub phase_index: Option<f64>,
    pub model: Option<String>,
    pub state: String,
    pub duration_ms: Option<f64>,
    pub tokens: Option<f64>,
    pub tool_calls: Option<f64>,
    pub prompt: Option<String>,
    pub result: Option<String>,
    pub task_id: Option<String>,
    pub inspectable: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Workflow {
    pub title: Option<String>,
    pub status: String,
    pub phases: Vec<WorkflowPhase>,
    pub agents: Vec<WorkflowAgent>,
    pub logs: Vec<String>,
    pub result: Option<String>,
    pub duration_ms: Option<f64>,
    pub total_tokens: Option<f64>,
    pub total_tool_calls: Option<f64>,
    pub summary: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct BoardMember {
    pub name: String,
    pub role: Option<String>,
    pub model: Option<String>,
    pub status: String,
    pub task_id: Option<String>,
    pub inspectable: bool,
    pub workspace_mode: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct BoardMessage {
    pub seq: f64,
    pub agent: String,
    pub time: Option<String>,
    pub kind: Option<String>,
    pub text: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Board {
    pub title: Option<String>,
    pub backend: Option<String>,
    pub members: Vec<BoardMember>,
    pub messages: Vec<BoardMessage>,
}

/// One phase section of a workflow, with the agents it holds (`phaseGroups`).
pub struct PhaseGroup<'a> {
    pub key: String,
    pub title: String,
    pub status: TaskStatus,
    pub agents: Vec<&'a WorkflowAgent>,
}

impl Workflow {
    /// Agents that finished either way (`doneAgents`).
    pub fn done_agents(&self) -> usize {
        self.agents
            .iter()
            .filter(|a| a.state == "completed" || a.state == "failed")
            .count()
    }

    /// Vue `phaseGroups`: a section per phase, then the agents no phase claims.
    pub fn phase_groups(&self) -> Vec<PhaseGroup<'_>> {
        let mut groups: Vec<PhaseGroup<'_>> = self
            .phases
            .iter()
            .map(|phase| PhaseGroup {
                key: format!("phase-{}", phase.index),
                title: format!("Phase {} · {}", phase.index, phase.title),
                status: status_word(phase.status.as_deref().unwrap_or("pending")),
                agents: self
                    .agents
                    .iter()
                    .filter(|a| a.phase_index == Some(phase.index))
                    .collect(),
            })
            .collect();
        let unphased: Vec<&WorkflowAgent> = self
            .agents
            .iter()
            .filter(|a| {
                a.phase_index
                    .is_none_or(|i| !self.phases.iter().any(|p| p.index == i))
            })
            .collect();
        if !unphased.is_empty() {
            let status = if unphased.iter().any(|a| a.state == "failed") {
                TaskStatus::Failed
            } else if unphased.iter().any(|a| a.state == "running") {
                TaskStatus::Running
            } else if unphased.iter().all(|a| a.state == "completed") {
                TaskStatus::Completed
            } else {
                TaskStatus::Pending
            };
            groups.push(PhaseGroup {
                key: "phase-unphased".into(),
                title: if groups.is_empty() { "Agents" } else { "Other agents" }.into(),
                status,
                agents: unphased,
            });
        }
        groups
    }
}

/// A workflow, phase or agent state as a task status (`agentTaskStatus`, `drawerStatus`).
pub fn status_word(state: &str) -> TaskStatus {
    match state {
        "running" => TaskStatus::Running,
        "completed" => TaskStatus::Completed,
        "failed" => TaskStatus::Failed,
        "stopped" => TaskStatus::Stopped,
        "paused" => TaskStatus::Paused,
        _ => TaskStatus::Pending,
    }
}

/// `memberTaskStatus`.
pub fn member_status(status: &str) -> TaskStatus {
    match status {
        "working" => TaskStatus::Running,
        "killed" | "stopped" => TaskStatus::Stopped,
        _ => TaskStatus::Completed,
    }
}

impl WorkflowAgent {
    pub fn drill(&self) -> Option<DrillTarget> {
        let id = self.task_id.as_ref().filter(|_| self.inspectable)?;
        Some(DrillTarget {
            id: id.clone(),
            label: self.label.clone(),
            kind: Some("Agent".into()),
            status: Some(status_word(&self.state)),
            terminal: self.state == "completed" || self.state == "failed",
        })
    }
}

impl BoardMember {
    pub fn drill(&self) -> Option<DrillTarget> {
        let id = self.task_id.as_ref().filter(|_| self.inspectable)?;
        Some(DrillTarget {
            id: id.clone(),
            label: self.name.clone(),
            kind: Some(
                self.role
                    .clone()
                    .filter(|r| !r.is_empty())
                    .unwrap_or_else(|| "Worker".into()),
            ),
            status: Some(member_status(&self.status)),
            terminal: self.status == "killed",
        })
    }
}

/// `formatDuration`.
pub fn format_duration(ms: f64) -> String {
    if ms < 1_000.0 {
        return format!("{}ms", ms.round());
    }
    let seconds = ms / 1_000.0;
    if seconds < 60.0 {
        format!("{seconds:.1}s")
    } else {
        format!("{}m {}s", (seconds / 60.0).floor(), (seconds % 60.0).round())
    }
}

/// `formatNumber`: `toLocaleString` in en-GB, thousands grouped with commas.
pub fn format_number(value: f64) -> String {
    let rounded = value.round() as i64;
    let digits = rounded.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if rounded < 0 {
        out.insert(0, '-');
    }
    out
}

/// `stripAnsi`: drops CSI, OSC and two-byte escape sequences from shell output.
pub fn strip_ansi(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{9b}' {
            for c in chars.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&c) {
                    break;
                }
            }
            continue;
        }
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// `mergeTranscriptWindows`: the older rows the newer window does not hold, then the newer.
fn merge_rows(older: Vec<ChatRow>, newer: Vec<ChatRow>) -> Vec<ChatRow> {
    let ids: std::collections::HashSet<&str> = newer.iter().map(|r| r.id.as_str()).collect();
    let mut rows: Vec<ChatRow> = older
        .into_iter()
        .filter(|r| !ids.contains(r.id.as_str()))
        .collect();
    rows.extend(newer);
    rows
}

impl AppState {
    /// The selected native child and its owning session while that selection is still valid.
    fn native_agent_session(&self) -> Option<(&SessionEntry, &NativeAgentSelection)> {
        let selection = self.conversation.native_agent.as_ref()?;
        if self.conversation.missing_peer.is_some()
            || self.selected_session_id.as_deref() != Some(selection.session_id.as_str())
        {
            return None;
        }
        let session = self.sessions.iter().find(|s| {
            s.id == selection.session_id
                && Some(&s.project_id) == self.selected_project_id.as_ref()
        })?;
        if session.process_id != selection.process_id {
            return None;
        }
        Some((session, selection))
    }

    fn native_agent_listed_task(&self, task_id: &str) -> Option<&Task> {
        let (session, selection) = self.native_agent_session()?;
        if selection.task_id != task_id {
            return None;
        }
        session
            .native_agents
            .iter()
            .find(|task| task.id == task_id && task.native_agent.is_some())
    }

    /// The native child open over its parent conversation.
    pub fn selected_native_agent(&self) -> Option<&str> {
        let (_, selection) = self.native_agent_session()?;
        Some(selection.task_id.as_str())
    }

    /// Whether the selected native child is listed, active and safe to interrupt alone.
    pub fn native_agent_can_interrupt(&self, task_id: &str) -> bool {
        self.native_agent_listed_task(task_id).is_some_and(|task| {
            task.stoppable && !task.stops_all && task_active(task.status)
        })
    }

    /// Vue `canOpenTasks`: the harness's `taskOutput` capability, else any loaded
    /// conversation. Without it the shelf rows do not open and nothing is read. A native
    /// child's own readable flag decides, independently of the parent's capability.
    pub fn task_output_supported(&self) -> bool {
        if let Some(task) = self.task_drawer_root()
            && let Some(agent) = &task.native_agent
        {
            return agent.readable;
        }
        self.conversation
            .task_output
            .unwrap_or(self.conversation.snapshot.is_some())
    }

    /// The open drawer's root task: the snapshot's while it lists it, else the last seen.
    pub fn task_drawer_root(&self) -> Option<&Task> {
        if let Some((session, selection)) = self.native_agent_session() {
            if let Some(task) = session.native_agents.iter().find(|task| {
                task.id == selection.task_id && task.native_agent.is_some()
            }) {
                return Some(task);
            }
            if let Some(snapshot_task) = self.conversation.tasks().iter().find(|task| {
                task.id == selection.task_id && task.native_agent.is_some()
            }) {
                return Some(snapshot_task);
            }
            return self.conversation.task_drawer.task.as_ref().filter(|task| {
                task.id == selection.task_id && task.native_agent.is_some()
            });
        }
        if self.conversation.native_agent.is_some() {
            return None;
        }
        let id = self.conversation.task_open.as_deref()?;
        self.conversation
            .tasks()
            .iter()
            .find(|t| t.id == id)
            .or(self.conversation.task_drawer.task.as_ref().filter(|t| t.id == id))
    }

    /// Vue `active`: the root runs and the drilled leaf, if any, has not finished.
    pub fn task_drawer_active(&self) -> bool {
        let Some(task) = self.task_drawer_root() else {
            return false;
        };
        let drawer = &self.conversation.task_drawer;
        task_active(task.status) && !drawer.stack.last().is_some_and(|leaf| leaf.terminal)
    }

    /// Vue `currentTarget`.
    pub fn task_drawer_target(&self) -> Option<Target> {
        let task = self.task_drawer_root()?;
        let Some(leaf) = self.conversation.task_drawer.stack.last() else {
            let kind = if task.native_agent.is_some() {
                "Native agent".into()
            } else {
                super::conversation::task_kind_label(task)
            };
            return Some(Target {
                id: task.id.clone(),
                label: task.label.clone(),
                kind: Some(kind),
                status: task.status,
            });
        };
        let leaf_status = leaf.status.unwrap_or(TaskStatus::Completed);
        let status = if !self.task_drawer_active() && leaf_status == TaskStatus::Running {
            task.status
        } else {
            leaf_status
        };
        Some(Target {
            id: leaf.id.clone(),
            label: leaf.label.clone(),
            kind: leaf.kind.clone(),
            status,
        })
    }

    pub(super) fn task_drawer_open(&mut self, task_id: &str) {
        let task = self
            .conversation
            .tasks()
            .iter()
            .find(|t| t.id == task_id)
            .cloned();
        self.conversation.native_agent = None;
        self.conversation.task_open = Some(task_id.to_owned());
        self.conversation.task_drawer = TaskDrawer {
            task,
            ..TaskDrawer::default()
        };
        self.task_drawer_sync();
    }

    /// Open a harness-owned native child read-only over its parent conversation. Only a real
    /// native agent listed on the owning session can be selected; anything else is ignored.
    pub fn open_native_agent(&mut self, session_id: &str, task_id: &str) {
        let Some((project_id, process_id, listed_task)) = self
            .sessions
            .iter()
            .find(|session| session.id == session_id)
            .map(|session| {
                let listed = session
                    .native_agents
                    .iter()
                    .find(|task| task.id == task_id && task.native_agent.is_some())
                    .cloned();
                (session.project_id.clone(), session.process_id.clone(), listed)
            })
        else {
            return;
        };
        // A fresh conversation snapshot can report a native child before the workbench
        // session list catches up. Trust it only while it belongs to the active owner.
        let owner_active = self.active_session().is_some_and(|session| {
            session.id == session_id && session.process_id == process_id
        });
        let fallback_task = (listed_task.is_none() && owner_active)
            .then(|| {
                self.conversation
                    .tasks()
                    .iter()
                    .find(|task| task.id == task_id && task.native_agent.is_some())
                    .cloned()
            })
            .flatten();
        let Some(task) = listed_task.or(fallback_task) else {
            return;
        };
        let needs_select = self.selected_session_id.as_deref() != Some(session_id)
            || self.selected_project_id.as_deref() != Some(project_id.as_str());
        if needs_select {
            self.select_session(session_id);
        } else {
            // Already bound to this parent, perhaps from another tab or the phone library:
            // selecting a child still opens the conversation and its detail screen.
            if self.tab != Tab::Conversation {
                self.invalidate_attachment_picker();
            }
            self.drawer_open = false;
            self.project_menu_open = false;
            self.tab = Tab::Conversation;
            self.sync_gallery();
            self.enter_mobile_detail();
        }
        if self.selected_session_id.as_deref() != Some(session_id)
            || self.selected_project_id.as_deref() != Some(project_id.as_str())
        {
            return;
        }
        let Some(session) = self.sessions.iter().find(|session| session.id == session_id)
        else {
            return;
        };
        if session.process_id != process_id {
            return;
        }
        self.conversation.task_open = Some(task_id.to_owned());
        self.conversation.native_agent = Some(NativeAgentSelection {
            session_id: session_id.to_owned(),
            task_id: task_id.to_owned(),
            process_id,
        });
        self.conversation.task_drawer = TaskDrawer {
            task: Some(task),
            ..TaskDrawer::default()
        };
        self.task_drawer_sync();
    }

    /// Interrupt the selected native child through its owning process, only when the host
    /// listed it as safely scoped to this child alone.
    pub(super) fn interrupt_native_agent(&mut self, task_id: &str) -> bool {
        if !self.native_agent_can_interrupt(task_id) || !self.conversation_controlling() {
            return false;
        }
        let Some(selection) = self.conversation.native_agent.clone() else {
            return false;
        };
        if selection.process_id.is_empty() {
            return false;
        }
        if self.conn == ConnState::Live {
            let Some(net) = &self.net else {
                return false;
            };
            net.send(NetCommand::Rpc {
                id: format!("agent_task_stop:{task_id}"),
                tool: "patterm:agent:task-stop".into(),
                arguments: serde_json::json!({
                    "task_id": task_id,
                    "process_id": selection.process_id,
                }),
            });
        }
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|session| session.id == selection.session_id)
            && let Some(task) = session
                .native_agents
                .iter_mut()
                .find(|task| task.id == task_id)
        {
            task.status = TaskStatus::Stopped;
            task.stoppable = false;
        }
        if let Some(task) = self
            .conversation
            .task_drawer
            .task
            .as_mut()
            .filter(|task| task.id == task_id)
        {
            task.status = TaskStatus::Stopped;
            task.stoppable = false;
        }
        if let Some(task) = self
            .conversation
            .snapshot
            .as_mut()
            .and_then(|snapshot| snapshot.tasks.iter_mut().find(|task| task.id == task_id))
        {
            task.status = TaskStatus::Stopped;
            task.stoppable = false;
        }
        true
    }

    pub fn task_drawer_drill(&mut self, target: DrillTarget) {
        if target.id.is_empty()
            || self.task_drawer_target().is_some_and(|current| current.id == target.id)
        {
            return;
        }
        self.conversation.task_drawer.stack.push(target);
        self.task_drawer_sync();
    }

    /// Back to the root (`length` 0) or to the crumb at `length`.
    pub fn task_drawer_drill_to(&mut self, length: usize) {
        self.conversation.task_drawer.stack.truncate(length);
        self.task_drawer_sync();
    }

    /// Vue `handleBack`, which Escape also runs: up a level, or closed from the root.
    pub fn task_drawer_back(&mut self) {
        if self.conversation.task_drawer.stack.pop().is_some() {
            self.task_drawer_sync();
        } else {
            self.close_task();
        }
    }

    /// Reads the current target when it, or the agent's process, changed since the last read.
    fn task_drawer_sync(&mut self) {
        let Some(target) = self.task_drawer_target().map(|t| t.id) else {
            return;
        };
        let process = if self.selected_native_agent().is_some() {
            self.conversation
                .native_agent
                .as_ref()
                .map(|selection| selection.process_id.clone())
                .filter(|id| !id.is_empty())
        } else {
            self.active_agent_process_id().map(str::to_owned)
        };
        let drawer = &mut self.conversation.task_drawer;
        if drawer.target.as_deref() == Some(target.as_str()) && drawer.process == process {
            return;
        }
        drawer.clear_output();
        drawer.target = Some(target);
        drawer.process = process;
        self.task_drawer_read();
    }

    fn task_drawer_read(&mut self) {
        if self.conn != ConnState::Live || !self.task_output_supported() {
            return;
        }
        let drawer = &self.conversation.task_drawer;
        let (Some(net), Some(process), Some(target)) =
            (&self.net, drawer.process.as_deref(), drawer.target.as_deref())
        else {
            return;
        };
        let token = uuid::new_v4();
        let mut path = format!(
            "/api/agents/{}/tasks/{}/output",
            url_encode_component(process),
            url_encode_component(target)
        );
        if let Some(version) = &drawer.version {
            path.push_str("?since=");
            path.push_str(&url_encode_component(version));
        }
        net.send(NetCommand::HttpGet {
            id: format!("task_output:{token}"),
            path,
        });
        let drawer = &mut self.conversation.task_drawer;
        drawer.loading = drawer.format.is_none();
        drawer.read = Some(token);
        drawer.next_read_at = None;
    }

    /// Vue `loadOlder`: the transcript page before the oldest row shown.
    pub fn task_drawer_load_older(&mut self) {
        let drawer = &self.conversation.task_drawer;
        if self.conn != ConnState::Live || drawer.older.is_some() || !self.task_output_supported() {
            return;
        }
        let (Some(net), Some(process), Some(target), Some(cursor)) = (
            &self.net,
            drawer.process.as_deref(),
            drawer.target.as_deref(),
            drawer.older_cursor.as_deref(),
        ) else {
            return;
        };
        let token = uuid::new_v4();
        net.send(NetCommand::HttpGet {
            id: format!("task_output:{token}"),
            path: format!(
                "/api/agents/{}/tasks/{}/output?cursor={}",
                url_encode_component(process),
                url_encode_component(target),
                url_encode_component(cursor)
            ),
        });
        let drawer = &mut self.conversation.task_drawer;
        drawer.older = Some(token);
        drawer.older_error = None;
    }

    /// A `task_output:` reply. One whose token the drawer no longer holds is stale.
    pub fn task_output_reply(&mut self, key: &str, result: Option<Value>, error: Option<String>) {
        if self.conversation.native_agent.is_some() && self.selected_native_agent().is_none() {
            self.close_task();
            return;
        }
        let drawer = &mut self.conversation.task_drawer;
        let output = result.map(serde_json::from_value::<TaskOutput>);
        if drawer.older.as_deref() == Some(key) {
            drawer.older = None;
            match output {
                Some(Ok(TaskOutput::Messages {
                    messages, cursor, ..
                })) => {
                    let page = messages
                        .into_iter()
                        .map(|m| super::chat_row::from_message(m, false))
                        .collect();
                    drawer.rows = merge_rows(page, std::mem::take(&mut drawer.rows));
                    drawer.older_cursor = cursor.filter(|c| !c.is_empty());
                }
                Some(Ok(_)) => drawer.older_cursor = None,
                Some(Err(_)) | None => {
                    drawer.older_error =
                        Some(error.unwrap_or_else(|| "Earlier output unavailable".into()));
                }
            }
            return;
        }
        if drawer.read.as_deref() != Some(key) {
            return;
        }
        drawer.read = None;
        drawer.loading = false;
        let output = match output {
            Some(Ok(output)) => output,
            Some(Err(_)) => TaskOutput::Missing { version: None },
            None => {
                drawer.error = Some(error.unwrap_or_else(|| "Task output unavailable".into()));
                return;
            }
        };
        drawer.error = None;
        match output {
            TaskOutput::Unchanged { .. } => {}
            TaskOutput::Messages {
                version,
                messages,
                cursor,
            } => {
                drawer.version = Some(version);
                drawer.truncated = false;
                if drawer.format != Some(OutputFormat::Transcript) {
                    drawer.older_cursor = cursor.filter(|c| !c.is_empty());
                }
                let page = messages
                    .into_iter()
                    .map(|m| super::chat_row::from_message(m, false))
                    .collect();
                drawer.rows = merge_rows(std::mem::take(&mut drawer.rows), page);
                drawer.format = Some(OutputFormat::Transcript);
            }
            TaskOutput::Text {
                version,
                text,
                truncated,
            } => {
                drawer.version = Some(version);
                drawer.truncated = truncated;
                drawer.text = strip_ansi(&text);
                drawer.format = Some(OutputFormat::Text);
            }
            TaskOutput::Workflow { version, workflow } => {
                drawer.version = Some(version);
                drawer.truncated = false;
                match serde_json::from_value::<Workflow>(workflow) {
                    Ok(workflow) => {
                        drawer.workflow = Some(workflow);
                        drawer.format = Some(OutputFormat::Workflow);
                    }
                    Err(_) => drawer.format = Some(OutputFormat::Missing),
                }
            }
            TaskOutput::Board { version, board } => {
                drawer.version = Some(version);
                drawer.truncated = false;
                match serde_json::from_value::<Board>(board) {
                    Ok(board) => {
                        drawer.board = Some(board);
                        drawer.format = Some(OutputFormat::Board);
                    }
                    Err(_) => drawer.format = Some(OutputFormat::Missing),
                }
            }
            TaskOutput::Missing { version } => {
                drawer.version = version;
                drawer.truncated = false;
                drawer.format = Some(OutputFormat::Missing);
            }
        }
    }

    /// Keeps the open drawer's output current: rereads on a new target or process, once when
    /// the task settles or wakes, and every [`POLL_S`] while it runs.
    pub fn task_drawer_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        if self.conversation.native_agent.is_some() && self.selected_native_agent().is_none() {
            self.close_task();
            return true;
        }
        if self.conversation.task_open.is_none() && self.conversation.native_agent.is_none() {
            return false;
        }
        if self.task_drawer_root().is_none() {
            // Opened by id with no task to show (another thread's, or never listed).
            return false;
        }
        if self.conn != ConnState::Live || self.net.is_none() || !self.task_output_supported() {
            // The connection took any read with it; a reply that still arrives is stale.
            // A harness without task output has nothing to poll.
            let drawer = &mut self.conversation.task_drawer;
            let changed = drawer.read.take().is_some() | drawer.older.take().is_some();
            drawer.loading = false;
            drawer.next_read_at = None;
            return changed;
        }
        let before = (
            self.conversation.task_drawer.read.is_some(),
            self.conversation.task_drawer.format,
        );
        self.task_drawer_sync();
        let active = self.task_drawer_active();
        let drawer = &mut self.conversation.task_drawer;
        let woke = drawer.was_active.is_some_and(|was| was != active);
        if drawer.read.is_some() {
            // A read already out may predate the change: the settle or wake read waits for its
            // reply instead of being spent on it (Vue `watch(active)` reads again regardless).
            drawer.was_active.get_or_insert(active);
        } else {
            drawer.was_active = Some(active);
            if woke || drawer.format.is_none() && drawer.error.is_none() {
                self.task_drawer_read();
            } else if active {
                let at = *drawer.next_read_at.get_or_insert(now + POLL_S);
                if now >= at {
                    self.task_drawer_read();
                } else {
                    tx.wake_after(std::time::Duration::from_secs_f64(at - now));
                }
            } else {
                drawer.next_read_at = None;
            }
        }
        let drawer = &self.conversation.task_drawer;
        before != (drawer.read.is_some(), drawer.format)
    }
}
