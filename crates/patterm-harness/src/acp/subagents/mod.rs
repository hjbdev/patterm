//! Antigravity subagents, workflows and swarms, which ACP shows only as tool
//! calls. Their progress lives in agy's private files under
//! `brain/<id>/.system_generated/`: the parent's `logs/transcript.jsonl`,
//! each child's own transcript, `tasks/task-<step>.log`,
//! `steps/<step>/output.txt` and `swarm/`. None of it is protocol.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use regex::Regex;
use serde_json::{Map, Value};

use super::receipt::is_conversation_id;

mod matching;
mod tail;
mod transcript;
mod workflows;

pub(crate) use matching::subagent_id_of;
use matching::{invoke_kind, invoke_label, swarm_member_of, workflow_step};
use tail::Tail;
#[cfg(test)]
pub(crate) use workflows::WorkflowAgent;
pub(crate) use workflows::WorkflowLog;

const MAX_TASKS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Stopped,
}

impl TaskStatus {
    pub fn is_live(self) -> bool {
        matches!(self, Self::Pending | Self::Running)
    }
}

/// A unit of background work agy started.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentTask {
    Subagent {
        id: String,
        label: String,
        kind: String,
        status: TaskStatus,
        detail: Option<SubagentDetail>,
        /// Parent transcript spawn rows (`tool:<ACP tool call id>`), when linked.
        tool_ids: Vec<String>,
        /// Whether the child's own transcript is independently readable.
        readable: bool,
    },
    Workflow {
        /// `wf:<step>`.
        id: String,
        step: String,
        label: String,
        status: TaskStatus,
        phase: Option<String>,
        agents_done: usize,
        agents: usize,
    },
    Swarm {
        /// `swarm:<session>`.
        id: String,
        label: String,
        status: TaskStatus,
        working: usize,
        workers: usize,
        messages: usize,
    },
}

impl AgentTask {
    pub fn id(&self) -> &str {
        match self {
            Self::Subagent { id, .. } | Self::Workflow { id, .. } | Self::Swarm { id, .. } => id,
        }
    }

    pub fn status(&self) -> TaskStatus {
        match self {
            Self::Subagent { status, .. }
            | Self::Workflow { status, .. }
            | Self::Swarm { status, .. } => *status,
        }
    }
}

/// What a subagent last did.
#[derive(Debug, Clone, PartialEq)]
pub enum SubagentDetail {
    /// The first line of its latest reply.
    Reply(String),
    Tool {
        name: String,
        input: Map<String, Value>,
    },
    Error(String),
}

/// A step of a subagent's own transcript, once it is linked to the
/// `invoke_subagent` tool call that started it.
#[derive(Debug, Clone, PartialEq)]
pub enum SubagentStep {
    Thinking {
        step: i64,
        text: String,
        at: Option<SystemTime>,
    },
    Text {
        step: i64,
        text: String,
        at: Option<SystemTime>,
    },
    ToolCall {
        step: i64,
        index: usize,
        name: String,
        input: Map<String, Value>,
        at: Option<SystemTime>,
    },
    /// Pairs with the earlier `ToolCall` of the same step and index.
    ToolResult {
        step: i64,
        index: usize,
        output: String,
        failed: bool,
        at: Option<SystemTime>,
    },
    Error {
        step: i64,
        text: String,
        at: Option<SystemTime>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum SubagentEvent {
    /// Linking replays the child's transcript from the start.
    Step {
        subagent_id: String,
        parent_tool_call_id: String,
        step: SubagentStep,
    },
    /// Its rows under the old tool call no longer belong there.
    Detached { subagent_id: String },
}

#[derive(Debug, Clone, Default)]
struct Invoke {
    tool_call_id: String,
    label: String,
    kind: String,
    role: String,
    prompt: String,
}

struct PendingTool {
    step: i64,
    index: usize,
}

struct Subagent {
    id: String,
    parent: Option<String>,
    label: String,
    kind: String,
    role: String,
    prompt: String,
    status: TaskStatus,
    detail: Option<SubagentDetail>,
    tail: Tail,
    seen_steps: HashSet<i64>,
    pending_tools: VecDeque<PendingTool>,
    send_messages: usize,
    consumed_send_messages: usize,
    last_step_final: bool,
    authoritative: bool,
    historical_unlinked: bool,
    has_rows: bool,
}

struct Workflow {
    step: String,
    label: String,
    status: TaskStatus,
    phase: Option<String>,
    agents_done: usize,
    agents: usize,
    settled: bool,
    sizes: (Option<u64>, Option<u64>),
}

pub(crate) struct Tracker {
    session_id: String,
    brain: PathBuf,
    parent: Tail,
    parent_seen_steps: HashSet<i64>,
    parent_pending: VecDeque<(String, Map<String, Value>)>,
    observed: Vec<Invoke>,
    unlinked: Vec<Invoke>,
    subagents: Vec<Subagent>,
    workflows: Vec<Workflow>,
    swarm: Option<AgentTask>,
    owned: HashSet<String>,
    links: HashMap<String, String>,
    initial_load_pending: bool,
    last_tasks: Vec<AgentTask>,
    events: Vec<SubagentEvent>,
    tasks_changed: bool,
}

impl Tracker {
    pub fn new(brain: &Path, session_id: &str) -> Self {
        Self {
            session_id: session_id.to_owned(),
            brain: brain.to_owned(),
            parent: Tail::new(transcript_path(brain, session_id)),
            parent_seen_steps: HashSet::new(),
            parent_pending: VecDeque::new(),
            observed: Vec::new(),
            unlinked: Vec::new(),
            subagents: Vec::new(),
            workflows: Vec::new(),
            swarm: None,
            owned: HashSet::new(),
            links: HashMap::new(),
            initial_load_pending: false,
            last_tasks: Vec::new(),
            events: Vec::new(),
            tasks_changed: false,
        }
    }

    /// Subagent steps and detachments since the last call, and whether the
    /// task list changed.
    pub fn take(&mut self) -> (Vec<SubagentEvent>, bool) {
        (
            std::mem::take(&mut self.events),
            std::mem::take(&mut self.tasks_changed),
        )
    }

    pub fn tasks(&self) -> Vec<AgentTask> {
        let subagents = self.subagents.iter().map(|subagent| {
            let tool_ids: Vec<String> = subagent
                .parent
                .iter()
                .filter(|id| !id.is_empty())
                .map(|id| format!("tool:{id}"))
                .collect();
            let readable =
                transcript_path(&self.brain, &subagent.id).is_some_and(|path| path.is_file());
            AgentTask::Subagent {
                id: subagent.id.clone(),
                label: subagent.label.clone(),
                kind: subagent.kind.clone(),
                status: subagent.status,
                detail: subagent.detail.clone(),
                tool_ids,
                readable,
            }
        });
        let workflows = self.workflows.iter().map(|workflow| AgentTask::Workflow {
            id: format!("wf:{}", workflow.step),
            step: workflow.step.clone(),
            label: workflow.label.clone(),
            status: workflow.status,
            phase: workflow.phase.clone(),
            agents_done: workflow.agents_done,
            agents: workflow.agents,
        });
        let mut all: Vec<_> = subagents
            .chain(workflows)
            .chain(self.swarm.clone())
            .collect();
        let excess = all.len().saturating_sub(MAX_TASKS);
        all.drain(..excess);
        all
    }

    /// Whether a task id is one this session started: a subagent, workflow,
    /// swarm, or a child one of those spawned.
    pub fn owns(&self, task_id: &str) -> bool {
        self.subagents.iter().any(|subagent| subagent.id == task_id)
            || self
                .workflows
                .iter()
                .any(|workflow| format!("wf:{}", workflow.step) == task_id)
            || self
                .swarm
                .as_ref()
                .is_some_and(|swarm| swarm.id() == task_id)
            || self.owned.contains(task_id)
    }

    /// Whether anything is still moving, so the files are worth polling.
    pub fn needs_poll(&self) -> bool {
        !self.unlinked.is_empty()
            || self.parent.has_more
            || self
                .subagents
                .iter()
                .any(|subagent| subagent.status.is_live() || subagent.tail.has_more)
            || self
                .workflows
                .iter()
                .any(|workflow| workflow.status.is_live())
            || self
                .swarm
                .as_ref()
                .is_some_and(|swarm| swarm.status() == TaskStatus::Running)
    }

    /// Reads whatever the files gained. `initial_load` marks children that
    /// finished before Patterm attached as history, never to be re-paired.
    pub fn sync(&mut self, initial_load: bool) {
        if initial_load {
            self.initial_load_pending = true;
        }
        self.poll_parent();
        self.reconcile_unlinked();
        for index in 0..self.subagents.len() {
            let subagent = &self.subagents[index];
            if subagent.status != TaskStatus::Stopped || !subagent.has_rows {
                self.poll_subagent(index);
            }
        }
        self.sync_workflows();
        self.sync_swarm();
        if self.initial_load_pending && !self.parent.has_more {
            self.initial_load_pending = false;
            for subagent in &mut self.subagents {
                if subagent.parent.is_none() && !subagent.status.is_live() {
                    subagent.historical_unlinked = true;
                }
            }
        }
        self.note_tasks();
    }

    fn note_tasks(&mut self) {
        let tasks = self.tasks();
        if tasks != self.last_tasks {
            self.last_tasks = tasks;
            self.tasks_changed = true;
        }
    }

    fn subagent_index(&self, id: &str) -> Option<usize> {
        self.subagents.iter().position(|subagent| subagent.id == id)
    }

    fn subagent_mut(&mut self, id: &str) -> Option<&mut Subagent> {
        self.subagents.iter_mut().find(|subagent| subagent.id == id)
    }

    fn add_owned(&mut self, id: &str) {
        if id != self.session_id {
            self.owned.insert(id.to_owned());
        }
    }
}

fn transcript_path(brain: &Path, conversation_id: &str) -> Option<PathBuf> {
    is_conversation_id(conversation_id).then(|| {
        brain
            .join(conversation_id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl")
    })
}

fn file_size(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|metadata| metadata.len())
}

fn text_field<'a>(input: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    // agy capitalises tool argument names; older builds did not.
    let lower = name[..1].to_lowercase() + &name[1..];
    input
        .get(name)
        .or_else(|| input.get(&lower))
        .and_then(Value::as_str)
}

fn first_line(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default().trim();
    if line.chars().count() > 140 {
        format!("{}…", line.chars().take(137).collect::<String>())
    } else {
        line.to_owned()
    }
}

fn nonempty_or(text: String, fallback: &str) -> String {
    if text.is_empty() {
        fallback.to_owned()
    } else {
        text
    }
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("patterns are literals checked by the decode tests")
}
