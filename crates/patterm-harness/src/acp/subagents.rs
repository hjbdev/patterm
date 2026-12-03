//! Antigravity subagents, workflows and swarms, which ACP shows only as tool
//! calls. Their progress lives in agy's private files under
//! `brain/<id>/.system_generated/`: the parent's `logs/transcript.jsonl`,
//! each child's own transcript, `tasks/task-<step>.log`,
//! `steps/<step>/output.txt` and `swarm/`. None of it is protocol.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{Map, Value};

use super::receipt::{is_conversation_id, parse_timestamp};

const MAX_READ_BYTES: usize = 1024 * 1024;
const MAX_CHUNKS_PER_POLL: usize = 16;
const OVERSIZE_SCAN_CHUNK: usize = 64 * 1024;
const MAX_OVERSIZE_SCAN_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TASKS: usize = 20;
const MAX_OBSERVED_INVOKES: usize = 200;
// A child whose transcript ended on a tool-free reply and has gone quiet
// this long is done: agy sends no separate completion message.
const SETTLED_IDLE: Duration = Duration::from_secs(5);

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
        let subagents = self.subagents.iter().map(|subagent| AgentTask::Subagent {
            id: subagent.id.clone(),
            label: subagent.label.clone(),
            kind: subagent.kind.clone(),
            status: subagent.status,
            detail: subagent.detail.clone(),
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

    /// Follows an ACP tool call that may start or steer background agents.
    pub fn observe_tool_call(
        &mut self,
        tool_call_id: &str,
        name: &str,
        input: &Map<String, Value>,
        output: &str,
        raw_output: Option<&Value>,
    ) {
        match name {
            "invoke_subagent" => self.observe_invoke(tool_call_id, input, output, raw_output),
            "run_workflow" => {
                let description = text_field(input, "Description")
                    .map(str::trim)
                    .filter(|text| !text.is_empty());
                if let Some(step) = raw_output
                    .and_then(workflow_step_of)
                    .or_else(|| workflow_step(output))
                {
                    self.register_workflow(&step, description.unwrap_or("Workflow"));
                }
                self.sync(false);
            }
            "swarm" => {
                if let Some(member) = raw_output
                    .and_then(swarm_member_of)
                    .or_else(|| swarm_member(output))
                {
                    self.add_owned(&member);
                }
                self.sync_swarm();
                self.note_tasks();
            }
            "send_message" => {
                let recipient = text_field(input, "Recipient")
                    .unwrap_or_default()
                    .to_owned();
                if let Some(subagent) = self.subagent_mut(&recipient) {
                    subagent.status = TaskStatus::Running;
                    subagent.last_step_final = false;
                    self.note_tasks();
                }
            }
            "manage_subagents" => {
                self.manage(input);
                self.note_tasks();
            }
            _ => {}
        }
    }

    fn observe_invoke(
        &mut self,
        tool_call_id: &str,
        input: &Map<String, Value>,
        output: &str,
        raw_output: Option<&Value>,
    ) {
        let prior = self
            .observed
            .iter()
            .find(|invoke| invoke.tool_call_id == tool_call_id)
            .cloned()
            .unwrap_or_default();
        let label = invoke_label(input);
        let kind = invoke_kind(input);
        let pick = |fresh: String, earlier: String| if fresh.is_empty() { earlier } else { fresh };
        let invoke = Invoke {
            tool_call_id: tool_call_id.to_owned(),
            label: if label != "Subagent" || prior.label.is_empty() {
                label
            } else {
                prior.label
            },
            kind: if kind != "subagent" || prior.kind.is_empty() {
                kind
            } else {
                prior.kind
            },
            role: pick(
                text_field(input, "Role").unwrap_or_default().to_owned(),
                prior.role,
            ),
            prompt: pick(
                text_field(input, "Prompt").unwrap_or_default().to_owned(),
                prior.prompt,
            ),
        };
        self.observed
            .retain(|known| known.tool_call_id != tool_call_id);
        self.observed.push(invoke.clone());
        if self.observed.len() > MAX_OBSERVED_INVOKES {
            self.observed.remove(0);
        }
        let direct = raw_output
            .and_then(subagent_id_of)
            .or_else(|| subagent_id_of(&Value::String(output.to_owned())))
            .filter(|id| *id != self.session_id);
        if let Some(existing) = self.links.get(tool_call_id).cloned() {
            if let Some(direct) = direct.clone().filter(|direct| *direct != existing) {
                match self.subagent_index(&existing) {
                    Some(index) => self.detach(index, false),
                    None => {
                        self.links.remove(tool_call_id);
                    }
                }
                self.register(&direct, Some(tool_call_id), &invoke, true);
                self.sync(false);
                return;
            }
            let Some(index) = self.subagent_index(&existing) else {
                return;
            };
            if direct.as_deref() == Some(existing.as_str()) {
                self.subagents[index].authoritative = true;
            } else if !self.subagents[index].authoritative
                && match_score(&invoke, &self.subagents[index]) < 0
            {
                self.detach(index, true);
                self.sync(false);
                return;
            }
            let subagent = &mut self.subagents[index];
            if subagent.label == "Subagent" {
                subagent.label.clone_from(&invoke.label);
            }
            if subagent.kind == "subagent" {
                subagent.kind.clone_from(&invoke.kind);
            }
            if subagent.role.is_empty() {
                subagent.role.clone_from(&invoke.role);
            }
            if subagent.prompt.is_empty() {
                subagent.prompt.clone_from(&invoke.prompt);
            }
            self.note_tasks();
            return;
        }
        if let Some(direct) = direct {
            self.register(&direct, Some(tool_call_id), &invoke, true);
        } else if let Some(index) = self.match_unlinked_subagent(&invoke.role, &invoke.prompt) {
            self.attach(index, &invoke, false);
        } else if let Some(pending) = self
            .unlinked
            .iter_mut()
            .find(|item| item.tool_call_id == tool_call_id)
        {
            *pending = invoke;
        } else {
            self.unlinked.push(invoke);
        }
        self.sync(false);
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

    fn manage(&mut self, args: &Map<String, Value>) {
        let ids: Vec<&str> = args
            .get("ConversationIds")
            .or_else(|| args.get("conversationIds"))
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let kill_all = match text_field(args, "Action") {
            Some("kill_all") => true,
            Some("kill") => false,
            _ => return,
        };
        for subagent in &mut self.subagents {
            if subagent.status.is_live() && (kill_all || ids.contains(&subagent.id.as_str())) {
                subagent.status = TaskStatus::Stopped;
            }
        }
    }

    fn detach(&mut self, index: usize, requeue: bool) {
        let subagent = &mut self.subagents[index];
        let old = subagent.parent.take();
        subagent.authoritative = false;
        subagent.has_rows = false;
        let id = subagent.id.clone();
        if let Some(old) = &old
            && self.links.get(old) == Some(&id)
        {
            self.links.remove(old);
        }
        self.events
            .push(SubagentEvent::Detached { subagent_id: id });
        if requeue
            && let Some(old) = old
            && !self.unlinked.iter().any(|item| item.tool_call_id == old)
            && let Some(observed) = self
                .observed
                .iter()
                .find(|invoke| invoke.tool_call_id == old)
        {
            self.unlinked.push(observed.clone());
        }
    }

    fn attach(&mut self, index: usize, invoke: &Invoke, authoritative: bool) {
        let tool_call_id = invoke.tool_call_id.clone();
        self.unlinked
            .retain(|item| item.tool_call_id != tool_call_id);
        if self.subagents[index]
            .parent
            .as_ref()
            .is_some_and(|parent| *parent != tool_call_id)
        {
            self.detach(index, true);
        }
        if let Some(owner) = self.links.get(&tool_call_id).cloned()
            && owner != self.subagents[index].id
            && let Some(owner) = self.subagent_index(&owner)
        {
            self.detach(owner, false);
        }
        let subagent = &mut self.subagents[index];
        subagent.parent = Some(tool_call_id.clone());
        subagent.authoritative = authoritative;
        subagent.historical_unlinked = false;
        self.links.insert(tool_call_id, subagent.id.clone());
        if subagent.label == "Subagent" && !invoke.label.is_empty() {
            subagent.label.clone_from(&invoke.label);
        }
        if subagent.kind == "subagent" && !invoke.kind.is_empty() {
            subagent.kind.clone_from(&invoke.kind);
        }
        // Replay the child's log now its rows have a home.
        subagent.tail.rewind();
        subagent.seen_steps.clear();
        subagent.pending_tools.clear();
        subagent.send_messages = 0;
        subagent.has_rows = false;
    }

    fn match_unlinked_subagent(&self, role: &str, prompt: &str) -> Option<usize> {
        let candidates: Vec<usize> = (0..self.subagents.len())
            .filter(|&index| {
                let subagent = &self.subagents[index];
                subagent.parent.is_none()
                    && !subagent.historical_unlinked
                    && (role.is_empty() || subagent.role.is_empty() || subagent.role == role)
                    && (prompt.is_empty()
                        || subagent.prompt.is_empty()
                        || subagent.prompt == prompt)
            })
            .collect();
        let find = |test: &dyn Fn(&Subagent) -> bool| {
            candidates
                .iter()
                .copied()
                .find(|&index| test(&self.subagents[index]))
        };
        (!role.is_empty() && !prompt.is_empty())
            .then(|| find(&|subagent| subagent.role == role && subagent.prompt == prompt))
            .flatten()
            .or_else(|| {
                (!prompt.is_empty())
                    .then(|| find(&|subagent| subagent.prompt == prompt))
                    .flatten()
            })
            .or_else(|| {
                (!role.is_empty())
                    .then(|| find(&|subagent| subagent.role == role))
                    .flatten()
            })
            .or_else(|| candidates.first().copied())
    }

    fn register(
        &mut self,
        id: &str,
        tool_call_id: Option<&str>,
        invoke: &Invoke,
        authoritative: bool,
    ) {
        if let Some(tool_call_id) = tool_call_id {
            self.unlinked
                .retain(|item| item.tool_call_id != tool_call_id);
        }
        let attaching = tool_call_id.map(|tool_call_id| Invoke {
            tool_call_id: tool_call_id.to_owned(),
            ..invoke.clone()
        });
        if let Some(index) = self.subagent_index(id) {
            let subagent = &mut self.subagents[index];
            if !invoke.role.is_empty() && (subagent.role.is_empty() || authoritative) {
                subagent.role.clone_from(&invoke.role);
            }
            if !invoke.prompt.is_empty() && (subagent.prompt.is_empty() || authoritative) {
                subagent.prompt.clone_from(&invoke.prompt);
            }
            match attaching {
                Some(link)
                    if subagent.parent.is_none()
                        || (authoritative
                            && subagent.parent.as_deref() != Some(&link.tool_call_id)) =>
                {
                    self.attach(index, &link, authoritative);
                }
                link => {
                    if authoritative
                        && link.is_some_and(|link| {
                            subagent.parent.as_deref() == Some(&link.tool_call_id)
                        })
                    {
                        subagent.authoritative = true;
                    }
                    if subagent.label == "Subagent" && !invoke.label.is_empty() {
                        subagent.label.clone_from(&invoke.label);
                    }
                    if subagent.kind == "subagent" && !invoke.kind.is_empty() {
                        subagent.kind.clone_from(&invoke.kind);
                    }
                }
            }
            return;
        }
        if let Some(tool_call_id) = tool_call_id
            && let Some(owner) = self.links.get(tool_call_id).cloned()
            && owner != id
            && let Some(owner) = self.subagent_index(&owner)
        {
            self.detach(owner, true);
        }
        self.subagents.push(Subagent {
            id: id.to_owned(),
            parent: tool_call_id.map(str::to_owned),
            label: if invoke.label.is_empty() {
                "Subagent".into()
            } else {
                invoke.label.clone()
            },
            kind: if invoke.kind.is_empty() {
                "subagent".into()
            } else {
                invoke.kind.clone()
            },
            role: invoke.role.clone(),
            prompt: invoke.prompt.clone(),
            status: TaskStatus::Running,
            detail: None,
            tail: Tail::new(transcript_path(&self.brain, id)),
            seen_steps: HashSet::new(),
            pending_tools: VecDeque::new(),
            send_messages: 0,
            consumed_send_messages: 0,
            last_step_final: false,
            authoritative: tool_call_id.is_some() && authoritative,
            historical_unlinked: false,
            has_rows: false,
        });
        if let Some(tool_call_id) = tool_call_id {
            self.links.insert(tool_call_id.to_owned(), id.to_owned());
        }
    }

    // The best-scoring queued invoke for a child, removed from the queue.
    fn take_unlinked_invoke(&mut self, role: &str, prompt: &str, min_score: i32) -> Option<Invoke> {
        let probe = Invoke {
            role: role.to_owned(),
            prompt: prompt.to_owned(),
            ..Invoke::default()
        };
        let mut best: Option<(usize, i32)> = None;
        for (index, invoke) in self.unlinked.iter().enumerate() {
            let score = score(invoke, &probe);
            if score >= min_score && best.is_none_or(|(_, top)| score > top) {
                best = Some((index, score));
            }
        }
        best.map(|(index, _)| self.unlinked.remove(index))
    }

    fn reconcile_unlinked(&mut self) {
        // A provisional link whose invoke has since changed its Role or
        // Prompt to contradict the child is released.
        for index in 0..self.subagents.len() {
            let subagent = &self.subagents[index];
            if subagent.authoritative {
                continue;
            }
            let Some(parent) = &subagent.parent else {
                continue;
            };
            if let Some(current) = self
                .observed
                .iter()
                .find(|invoke| invoke.tool_call_id == *parent)
                && match_score(current, subagent) < 0
            {
                self.detach(index, true);
            }
        }
        if self.unlinked.is_empty() {
            return;
        }
        // So is one a queued invoke matches strictly better, so both re-pair.
        for index in 0..self.subagents.len() {
            let subagent = &self.subagents[index];
            if subagent.authoritative {
                continue;
            }
            let Some(parent) = &subagent.parent else {
                continue;
            };
            let current = self
                .observed
                .iter()
                .find(|invoke| invoke.tool_call_id == *parent)
                .map_or(0, |invoke| match_score(invoke, subagent));
            if self
                .unlinked
                .iter()
                .any(|invoke| match_score(invoke, subagent) > current)
            {
                self.detach(index, true);
            }
        }
        // Pair unlinked children and invokes, most specific matches first.
        for min_score in [3, 2, 1, 0] {
            for index in 0..self.subagents.len() {
                let subagent = &self.subagents[index];
                if subagent.parent.is_some()
                    || subagent.historical_unlinked
                    || self.unlinked.is_empty()
                {
                    continue;
                }
                let (role, prompt) = (subagent.role.clone(), subagent.prompt.clone());
                if let Some(invoke) = self.take_unlinked_invoke(&role, &prompt, min_score) {
                    self.attach(index, &invoke, false);
                }
            }
        }
    }

    fn poll_parent(&mut self) {
        for _ in 0..MAX_CHUNKS_PER_POLL {
            for line in self.parent.read_new_lines() {
                let Ok(Value::Object(row)) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let Some(step) = row.get("step_index").and_then(Value::as_i64)
                    && !self.parent_seen_steps.insert(step)
                {
                    continue;
                }
                self.parent_row(&row);
            }
            if !self.parent.has_more {
                break;
            }
        }
    }

    fn parent_row(&mut self, row: &Map<String, Value>) {
        let field = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
        match (field("type"), field("source")) {
            ("USER_INPUT", "USER_EXPLICIT") => self.parent_pending.clear(),
            ("PLANNER_RESPONSE", "MODEL") => {
                let Some(calls) = row.get("tool_calls").and_then(Value::as_array) else {
                    return;
                };
                for call in calls.iter().filter_map(Value::as_object) {
                    let name = call
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let args = parse_tool_args(call.get("args"));
                    match name.as_str() {
                        "send_message" => {
                            let recipient = args
                                .get("Recipient")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            if let Some(subagent) = self.subagent_mut(&recipient) {
                                subagent.status = TaskStatus::Running;
                                subagent.last_step_final = false;
                            }
                        }
                        "manage_subagents" => self.manage(&args),
                        _ => {}
                    }
                    self.parent_pending.push_back((name, args));
                }
            }
            ("GENERIC", "MODEL") if !self.parent_pending.is_empty() => {
                let Some((name, args)) = self.parent_pending.pop_front() else {
                    return;
                };
                let content = row.get("content").cloned().unwrap_or(Value::Null);
                match name.as_str() {
                    "invoke_subagent" => {
                        let Some(id) = subagent_id_of(&content).filter(|id| *id != self.session_id)
                        else {
                            return;
                        };
                        let linked = self
                            .subagent_index(&id)
                            .is_some_and(|index| self.subagents[index].parent.is_some());
                        let (role, prompt) = (
                            text_field(&args, "Role").unwrap_or_default(),
                            text_field(&args, "Prompt").unwrap_or_default(),
                        );
                        let matched = if linked {
                            None
                        } else {
                            self.take_unlinked_invoke(role, prompt, 0)
                        };
                        let invoke = Invoke {
                            tool_call_id: String::new(),
                            label: matched
                                .as_ref()
                                .map(|m| m.label.clone())
                                .filter(|label| label != "Subagent")
                                .unwrap_or_else(|| invoke_label(&args)),
                            kind: matched
                                .as_ref()
                                .map(|m| m.kind.clone())
                                .filter(|kind| kind != "subagent")
                                .unwrap_or_else(|| invoke_kind(&args)),
                            role: text_field(&args, "Role")
                                .map(str::to_owned)
                                .or_else(|| matched.as_ref().map(|m| m.role.clone()))
                                .unwrap_or_default(),
                            prompt: text_field(&args, "Prompt")
                                .map(str::to_owned)
                                .or_else(|| matched.as_ref().map(|m| m.prompt.clone()))
                                .unwrap_or_default(),
                        };
                        self.register(
                            &id,
                            matched.as_ref().map(|m| m.tool_call_id.as_str()),
                            &invoke,
                            false,
                        );
                    }
                    "run_workflow" => {
                        let content = content.as_str().unwrap_or_default();
                        if let Some(step) = workflow_step(content) {
                            let description = TASK_DESCRIPTION
                                .captures(content)
                                .map(|captures| captures[1].trim().to_owned())
                                .filter(|text| !text.is_empty())
                                .or_else(|| {
                                    text_field(&args, "Description")
                                        .map(|text| text.trim().to_owned())
                                        .filter(|text| !text.is_empty())
                                })
                                .unwrap_or_else(|| "Workflow".into());
                            self.register_workflow(&step, &description);
                        }
                    }
                    "swarm" => {
                        if let Some(member) = swarm_member_of(&content) {
                            self.add_owned(&member);
                        }
                    }
                    _ => {}
                }
            }
            ("SYSTEM_MESSAGE", _) => {
                if let Some(content) = row.get("content").and_then(Value::as_str) {
                    self.parent_system_message(content);
                }
            }
            _ => {}
        }
    }

    fn parent_system_message(&mut self, content: &str) {
        if let Some(captures) = WORKFLOW_MESSAGE.captures(content) {
            let step = captures[1].to_owned();
            let body = captures.get(2).map_or("", |body| body.as_str());
            let header = WORKFLOW_HEADER.captures(body);
            let exists = self.workflows.iter().any(|workflow| workflow.step == step);
            if !exists {
                let Some(header) = &header else { return };
                self.register_workflow(&step, &header[1]);
            }
            let outcome = header.as_ref().map(|header| header[2].to_lowercase());
            let Some(workflow) = self
                .workflows
                .iter_mut()
                .find(|workflow| workflow.step == step)
            else {
                return;
            };
            workflow.status = if outcome.as_deref() == Some("failed") || TASK_FAILED.is_match(body)
            {
                TaskStatus::Failed
            } else if outcome.as_deref() == Some("stopped") {
                TaskStatus::Stopped
            } else {
                TaskStatus::Completed
            };
            workflow.settled = true;
            workflow.sizes = (None, None);
            return;
        }
        if SWARM_MESSAGE.is_match(content) {
            self.sync_swarm();
            return;
        }
        let Some(captures) = AGENT_MESSAGE.captures(content) else {
            return;
        };
        let Some(index) = self.subagent_index(&captures[1]) else {
            return;
        };
        // Read the child first, to tell its own send_message progress from
        // the harness reporting its turn finished.
        self.poll_subagent(index);
        let reply = first_line(captures.get(2).map_or("", |body| body.as_str()));
        let subagent = &mut self.subagents[index];
        if !reply.is_empty() && subagent.status != TaskStatus::Failed {
            subagent.detail = Some(SubagentDetail::Reply(reply));
        }
        if subagent.send_messages > subagent.consumed_send_messages {
            subagent.consumed_send_messages += 1;
        } else if subagent.pending_tools.is_empty() && subagent.status.is_live() {
            subagent.status = TaskStatus::Completed;
        }
    }

    fn poll_subagent(&mut self, index: usize) {
        let mut events = Vec::new();
        let subagent = &mut self.subagents[index];
        for _ in 0..MAX_CHUNKS_PER_POLL {
            for line in subagent.tail.read_new_lines() {
                let Ok(Value::Object(row)) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let Some(step) = row.get("step_index").and_then(Value::as_i64) else {
                    continue;
                };
                if !subagent.seen_steps.insert(step) {
                    continue;
                }
                let mut emit = |step: SubagentStep| {
                    if let Some(parent) = &subagent.parent {
                        events.push(SubagentEvent::Step {
                            subagent_id: subagent.id.clone(),
                            parent_tool_call_id: parent.clone(),
                            step,
                        });
                        true
                    } else {
                        false
                    }
                };
                let field = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
                let at = row
                    .get("created_at")
                    .and_then(Value::as_str)
                    .and_then(parse_timestamp)
                    .map(|millis| UNIX_EPOCH + Duration::from_millis(millis));
                let content = field("content").to_owned();
                match (field("type"), field("source")) {
                    ("PLANNER_RESPONSE", "MODEL") => {
                        let thinking = field("thinking").trim().to_owned();
                        if !thinking.is_empty() {
                            subagent.has_rows |= emit(SubagentStep::Thinking {
                                step,
                                text: thinking,
                                at,
                            });
                        }
                        if !content.trim().is_empty() {
                            let summary = first_line(&content);
                            if !summary.is_empty() {
                                subagent.detail = Some(SubagentDetail::Reply(summary));
                            }
                            subagent.has_rows |= emit(SubagentStep::Text {
                                step,
                                text: content.clone(),
                                at,
                            });
                        }
                        let calls = row
                            .get("tool_calls")
                            .and_then(Value::as_array)
                            .map_or(&[][..], Vec::as_slice);
                        for (call_index, call) in calls.iter().enumerate() {
                            let Some(call) = call.as_object() else {
                                continue;
                            };
                            let name = call
                                .get("name")
                                .and_then(Value::as_str)
                                .filter(|name| !name.is_empty())
                                .unwrap_or("Tool")
                                .to_owned();
                            if name == "send_message" {
                                subagent.send_messages += 1;
                            }
                            let input = parse_tool_args(call.get("args"));
                            subagent.pending_tools.push_back(PendingTool {
                                step,
                                index: call_index,
                            });
                            subagent.detail = Some(SubagentDetail::Tool {
                                name: name.clone(),
                                input: input.clone(),
                            });
                            if subagent.status == TaskStatus::Completed {
                                subagent.status = TaskStatus::Running;
                            }
                            subagent.has_rows |= emit(SubagentStep::ToolCall {
                                step,
                                index: call_index,
                                name,
                                input,
                                at,
                            });
                        }
                        subagent.last_step_final = calls.is_empty()
                            && (!content.trim().is_empty() || field("status") == "DONE");
                        if field("status") == "ERROR" {
                            subagent.status = TaskStatus::Failed;
                            subagent.detail = Some(SubagentDetail::Error(nonempty_or(
                                first_line(&content),
                                "Subagent step failed",
                            )));
                        }
                    }
                    ("GENERIC", "MODEL") if !subagent.pending_tools.is_empty() => {
                        let Some(call) = subagent.pending_tools.pop_front() else {
                            continue;
                        };
                        let failed = field("status") == "ERROR";
                        subagent.has_rows |= emit(SubagentStep::ToolResult {
                            step: call.step,
                            index: call.index,
                            output: content,
                            failed,
                            at,
                        });
                    }
                    ("ERROR_MESSAGE", _) => {
                        subagent.status = TaskStatus::Failed;
                        subagent.detail = Some(SubagentDetail::Error(nonempty_or(
                            first_line(&content),
                            "Subagent error",
                        )));
                        if !content.trim().is_empty() {
                            subagent.has_rows |= emit(SubagentStep::Error {
                                step,
                                text: content,
                                at,
                            });
                        }
                    }
                    _ => {}
                }
            }
            if !subagent.tail.has_more {
                break;
            }
        }
        let quiet = subagent
            .tail
            .modified
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|idle| idle > SETTLED_IDLE);
        if subagent.status == TaskStatus::Running
            && subagent.last_step_final
            && subagent.pending_tools.is_empty()
            && quiet
        {
            subagent.status = TaskStatus::Completed;
        }
        self.events.extend(events);
    }

    fn add_owned(&mut self, id: &str) {
        if id != self.session_id {
            self.owned.insert(id.to_owned());
        }
    }

    fn register_workflow(&mut self, step: &str, label: &str) {
        if let Some(workflow) = self
            .workflows
            .iter_mut()
            .find(|workflow| workflow.step == step)
        {
            if label != "Workflow" && workflow.label == "Workflow" {
                workflow.label = label.to_owned();
            }
            return;
        }
        self.workflows.push(Workflow {
            step: step.to_owned(),
            label: if label.is_empty() {
                format!("Workflow ({step})")
            } else {
                label.to_owned()
            },
            status: TaskStatus::Running,
            phase: None,
            agents_done: 0,
            agents: 0,
            settled: false,
            sizes: (None, None),
        });
    }

    fn sync_workflows(&mut self) {
        let generated = self.brain.join(&self.session_id).join(".system_generated");
        let mut owned = Vec::new();
        for workflow in &mut self.workflows {
            let log_path = generated
                .join("tasks")
                .join(format!("task-{}.log", workflow.step));
            let output_path = generated
                .join("steps")
                .join(&workflow.step)
                .join("output.txt");
            let sizes = (file_size(&log_path), file_size(&output_path));
            if sizes == workflow.sizes {
                continue;
            }
            workflow.sizes = sizes;
            let read = |path: &Path, size: Option<u64>| {
                size.filter(|size| *size > 0)
                    .and_then(|_| std::fs::read(path).ok())
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .unwrap_or_default()
            };
            let (log, output) = (read(&log_path, sizes.0), read(&output_path, sizes.1));
            if log.is_empty() && output.is_empty() {
                continue;
            }
            let parsed =
                WorkflowLog::parse(&log, &output, workflow.settled.then_some(workflow.status));
            owned.extend(
                parsed
                    .agents
                    .iter()
                    .filter_map(|agent| agent.conversation_id.clone()),
            );
            if workflow.label == "Workflow"
                && let Some(title) = parsed.title
            {
                workflow.label = title;
            }
            if !workflow.settled && !parsed.status.is_live() {
                workflow.status = parsed.status;
                workflow.settled = true;
            }
            workflow.phase = parsed.phases.last().cloned();
            workflow.agents = parsed.agents.len();
            workflow.agents_done = parsed
                .agents
                .iter()
                .filter(|agent| matches!(agent.state, TaskStatus::Completed | TaskStatus::Failed))
                .count();
        }
        for id in owned {
            self.add_owned(&id);
        }
    }

    fn sync_swarm(&mut self) {
        let Some(summary) = SwarmSummary::read(&self.brain, &self.session_id) else {
            return;
        };
        for worker in &summary.worker_ids {
            self.add_owned(worker);
        }
        let status = if summary.active > 0 {
            TaskStatus::Running
        } else if summary.total > 0 && summary.killed == summary.total {
            TaskStatus::Stopped
        } else {
            TaskStatus::Completed
        };
        self.swarm = Some(AgentTask::Swarm {
            id: format!("swarm:{}", self.session_id),
            label: summary.title.unwrap_or_else(|| "Swarm".into()),
            status,
            working: summary.active,
            workers: summary.total,
            messages: summary.messages,
        });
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

fn score(invoke: &Invoke, other: &Invoke) -> i32 {
    match_pair((&invoke.role, &invoke.prompt), (&other.role, &other.prompt))
}

fn match_score(invoke: &Invoke, subagent: &Subagent) -> i32 {
    match_pair(
        (&invoke.role, &invoke.prompt),
        (&subagent.role, &subagent.prompt),
    )
}

// How specifically an invoke's Role and Prompt match a child's: -1 when they
// contradict, 3 when both agree, 2 on the prompt, 1 on the role.
fn match_pair((role, prompt): (&str, &str), (other_role, other_prompt): (&str, &str)) -> i32 {
    let both = |a: &str, b: &str| !a.is_empty() && !b.is_empty();
    if (both(role, other_role) && role != other_role)
        || (both(prompt, other_prompt) && prompt != other_prompt)
    {
        -1
    } else if both(role, other_role) && both(prompt, other_prompt) {
        3
    } else if both(prompt, other_prompt) {
        2
    } else if both(role, other_role) {
        1
    } else {
        0
    }
}

fn invoke_label(input: &Map<String, Value>) -> String {
    if let Some(role) = text_field(input, "Role")
        .map(str::trim)
        .filter(|role| !role.is_empty())
    {
        return role.to_owned();
    }
    let line = first_line(text_field(input, "Prompt").unwrap_or_default());
    if line.is_empty() {
        "Subagent".into()
    } else if line.chars().count() > 80 {
        format!("{}…", line.chars().take(77).collect::<String>())
    } else {
        line
    }
}

fn invoke_kind(input: &Map<String, Value>) -> String {
    text_field(input, "TypeName")
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .unwrap_or("subagent")
        .to_owned()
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

// Transcript tool arguments are JSON-encoded strings.
fn parse_tool_args(value: Option<&Value>) -> Map<String, Value> {
    let Some(Value::Object(args)) = value else {
        return Map::new();
    };
    args.iter()
        .map(|(key, item)| {
            let parsed = item
                .as_str()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_else(|| item.clone());
            (key.clone(), parsed)
        })
        .collect()
}

/// The child conversation id in an `invoke_subagent` result, structured or
/// as the plain-text JSON summary agy sometimes sends.
pub(crate) fn subagent_id_of(value: &Value) -> Option<String> {
    match value {
        Value::Object(row) => {
            let direct = row
                .get("conversationId")
                .or_else(|| row.get("conversation_id"))
                .and_then(Value::as_str);
            if let Some(id) = direct.filter(|id| is_conversation_id(id)) {
                return Some(id.to_owned());
            }
            ["output", "text", "content", "result"]
                .iter()
                .find_map(|key| row.get(*key).and_then(subagent_id_of))
        }
        Value::String(text) => CONVERSATION_FIELD
            .captures(text)
            .or_else(|| BRAIN_URI.captures(text))
            .map(|captures| captures[1].to_owned()),
        _ => None,
    }
}

fn workflow_step(text: &str) -> Option<String> {
    WORKFLOW_TASK_ID
        .captures(text)
        .or_else(|| WORKFLOW_LOG.captures(text))
        .map(|captures| captures[1].to_owned())
}

fn workflow_step_of(value: &Value) -> Option<String> {
    workflow_step(
        &value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned),
    )
}

fn swarm_member(text: &str) -> Option<String> {
    SWARM_MEMBER
        .captures(text)
        .map(|captures| captures[1].to_owned())
}

fn swarm_member_of(value: &Value) -> Option<String> {
    if let Some(id) = value
        .get("conversation_id")
        .and_then(Value::as_str)
        .filter(|id| is_conversation_id(id))
    {
        return Some(id.to_owned());
    }
    swarm_member(
        &value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned),
    )
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("patterns are literals checked by the decode tests")
}

static CONVERSATION_FIELD: LazyLock<Regex> =
    LazyLock::new(|| regex(r#""conversationId"\s*:\s*"([A-Za-z0-9_-]{1,128})""#));
static BRAIN_URI: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"/brain/([A-Za-z0-9_-]{1,128})/\.system_generated/logs/transcript\.jsonl")
});
static WORKFLOW_TASK_ID: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\btask id:\s*[A-Za-z0-9_-]+/task-(\d{1,12})\b"));
static WORKFLOW_LOG: LazyLock<Regex> = LazyLock::new(|| regex(r"\btask-(\d{1,12})\.log\b"));
static SWARM_MEMBER: LazyLock<Regex> =
    LazyLock::new(|| regex(r#""conversation_id"\s*:\s*"([A-Za-z0-9_-]{1,128})""#));
static TASK_DESCRIPTION: LazyLock<Regex> =
    LazyLock::new(|| regex(r"\bTask Description:\s*([^\n]+)"));
static WORKFLOW_MESSAGE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\bsender=[A-Za-z0-9_-]{1,128}/task-(\d{1,12})\b[^\n]*\bcontent=((?s:.*?))(?:\n</SYSTEM_MESSAGE>|$)",
    )
});
static WORKFLOW_HEADER: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"(?i)\bWorkflow\s+"([^"]+)"\s+(completed|failed|stopped)\."#));
static TASK_FAILED: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^Task id [^\n]+ failed"));
static SWARM_MESSAGE: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)content=\[(?:swarm|board)\]"));
static AGENT_MESSAGE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\[Message\][^\n]*\bsender=([A-Za-z0-9_-]{1,128})\b[^\n]*\bcontent=((?s:.*?))(?:\n</SYSTEM_MESSAGE>|$)",
    )
});
static OUTPUT_MARKER: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?:^|\r?\n)Output:\r?\n((?s:.*))$"));
static LOG_HEADER: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"(?m)^Workflow "([^"]+)" (completed|failed|stopped)\."#));
static PHASE: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^\[phase\]\s+(.+)$"));
static AGENT_DONE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)^\[agent:([^\]]+)\]\s*(.+?):\s*(done|completed|running|started|pending|failed|error|skipped)(?:\s*\(([A-Za-z0-9_-]{1,128})\))?(?::\s*((?s:.*)))?$",
    )
});
static AGENT_START: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)^\[agent:([^\]]+)\]\s*(.+?)(?:\s*\(([A-Za-z0-9_-]{1,128})\))?$"));
static OVERSIZE_FIELDS: LazyLock<[Regex; 5]> = LazyLock::new(|| {
    [
        regex(r#"(?:^|[^\\])"step_index"\s*:\s*(\d+)"#),
        regex(r#"(?:^|[^\\])"type"\s*:\s*"([A-Z_]+)""#),
        regex(r#"(?:^|[^\\])"source"\s*:\s*"([A-Z_]+)""#),
        regex(r#"(?:^|[^\\])"status"\s*:\s*"([A-Z_]+)""#),
        regex(r#"(?:^|[^\\])"created_at"\s*:\s*"([^"]+)""#),
    ]
});

/// The parts of a workflow's `tasks/task-<step>.log` (or, failing that, its
/// `steps/<step>/output.txt`) that decide its status and owned children.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WorkflowLog {
    pub title: Option<String>,
    pub status: TaskStatus,
    pub phases: Vec<String>,
    pub agents: Vec<WorkflowAgent>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WorkflowAgent {
    pub label: String,
    pub phase: Option<usize>,
    pub state: TaskStatus,
    pub conversation_id: Option<String>,
}

impl WorkflowLog {
    pub fn parse(log: &str, output: &str, settled: Option<TaskStatus>) -> Self {
        let header = LOG_HEADER.captures(output);
        let mut body = log.to_owned();
        if body.is_empty() {
            body = output.find("\nLogs:\n").map_or_else(String::new, |index| {
                output[index + "\nLogs:\n".len()..].to_owned()
            });
        }
        let mut section = body.as_str();
        let mut has_result = false;
        let marked = if body.is_empty() {
            output
        } else {
            body.as_str()
        };
        if let Some(captures) = OUTPUT_MARKER.captures(marked) {
            if !body.is_empty() {
                section = &body[..captures.get(0).map_or(0, |whole| whole.start())];
            }
            has_result = !captures[1].trim().is_empty();
        }
        let mut phases = Vec::new();
        let mut agents: Vec<WorkflowAgent> = Vec::new();
        for raw in section.lines() {
            let line = raw.trim();
            let line = line.strip_prefix("- ").map_or(line, str::trim_start);
            if line.is_empty() {
                continue;
            }
            if let Some(captures) = PHASE.captures(line) {
                phases.push(captures[1].trim().to_owned());
                continue;
            }
            let phase = (!phases.is_empty()).then_some(phases.len());
            if let Some(captures) = AGENT_DONE.captures(line) {
                let label = captures[2].trim().to_owned();
                let state = match captures[3].to_lowercase().as_str() {
                    "done" | "completed" => TaskStatus::Completed,
                    "failed" | "error" => TaskStatus::Failed,
                    "running" | "started" => TaskStatus::Running,
                    _ => TaskStatus::Pending,
                };
                let id = captures.get(4).map(|id| id.as_str().to_owned());
                let unidentified = |agent: &WorkflowAgent| {
                    agent.conversation_id.is_none() && agent.label == label && agent.phase == phase
                };
                let existing = match &id {
                    Some(id) => agents
                        .iter()
                        .position(|agent| agent.conversation_id.as_ref() == Some(id))
                        .or_else(|| agents.iter().position(unidentified)),
                    None => agents.iter().position(unidentified),
                };
                match existing {
                    Some(index) => {
                        if id.is_some() {
                            agents[index].conversation_id = id;
                        }
                        agents[index].state = state;
                    }
                    None => agents.push(WorkflowAgent {
                        label,
                        phase,
                        state,
                        conversation_id: id,
                    }),
                }
                continue;
            }
            if let Some(captures) = AGENT_START.captures(line) {
                let id = captures.get(3).map(|id| id.as_str().to_owned());
                if id.is_none() || !agents.iter().any(|agent| agent.conversation_id == id) {
                    agents.push(WorkflowAgent {
                        label: captures[2].trim().to_owned(),
                        phase,
                        state: TaskStatus::Running,
                        conversation_id: id,
                    });
                }
            }
        }
        let header_status = header.as_ref().map(|header| match &header[2] {
            "failed" => TaskStatus::Failed,
            "stopped" => TaskStatus::Stopped,
            _ => TaskStatus::Completed,
        });
        let status = match settled {
            Some(status) if status != TaskStatus::Running => status,
            _ => header_status.unwrap_or_else(|| {
                if has_result
                    && !agents
                        .iter()
                        .any(|agent| agent.state == TaskStatus::Running)
                {
                    if agents.iter().any(|agent| agent.state == TaskStatus::Failed) {
                        TaskStatus::Failed
                    } else {
                        TaskStatus::Completed
                    }
                } else {
                    settled.unwrap_or(TaskStatus::Running)
                }
            }),
        };
        Self {
            title: header.map(|header| header[1].to_owned()),
            status,
            phases,
            agents,
        }
    }
}

struct SwarmSummary {
    title: Option<String>,
    worker_ids: Vec<String>,
    active: usize,
    total: usize,
    killed: usize,
    messages: usize,
}

impl SwarmSummary {
    fn read(brain: &Path, session_id: &str) -> Option<Self> {
        if !is_conversation_id(session_id) {
            return None;
        }
        let directory = brain
            .join(session_id)
            .join(".system_generated")
            .join("swarm");
        let (members_file, board_file) = (
            directory.join("members.json"),
            directory.join("board.jsonl"),
        );
        if !directory.join("swarm.json").exists() && !members_file.exists() && !board_file.exists()
        {
            return None;
        }
        let board: Vec<Value> = std::fs::read_to_string(&board_file)
            .map(|text| {
                text.lines()
                    .filter_map(|line| serde_json::from_str(line).ok())
                    .collect()
            })
            .unwrap_or_default();
        let messages = board.iter().filter(|row| row.is_object()).count();
        let latest_seq = board
            .iter()
            .enumerate()
            .filter(|(_, row)| row.is_object())
            .map(|(index, row)| {
                row.get("seq")
                    .and_then(Value::as_f64)
                    .unwrap_or(index as f64 + 1.0)
            })
            .fold(0.0, f64::max);
        let members: Value = std::fs::read(&members_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut summary = Self {
            title: members
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned),
            worker_ids: Vec::new(),
            active: 0,
            total: 0,
            killed: 0,
            messages,
        };
        for (name, member) in members
            .get("members")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let Some(member) = member.as_object() else {
                continue;
            };
            let text = |key: &str| member.get(key).and_then(Value::as_str).unwrap_or_default();
            let conversation_id = text("conversation_id");
            let wait_since = member.get("wait_since").and_then(Value::as_f64);
            let (desired, phase) = (
                text("desired_state").to_uppercase(),
                text("phase").to_uppercase(),
            );
            let killed = member.get("killed") == Some(&Value::Bool(true));
            let stopped = desired == "STOPPED" || phase == "STOPPED";
            let waiting = phase == "WAITING"
                || phase == "IDLE"
                || wait_since.is_some_and(|since| since > 0.0 && since >= latest_seq);
            if !conversation_id.is_empty()
                && conversation_id != session_id
                && is_conversation_id(conversation_id)
            {
                summary.worker_ids.push(conversation_id.to_owned());
            }
            let coordinator = conversation_id == session_id
                || text("role") == "coordinator"
                || name == "coordinator";
            if !coordinator {
                summary.total += 1;
                if killed {
                    summary.killed += 1;
                } else if !stopped && !waiting {
                    summary.active += 1;
                }
            }
        }
        Some(summary)
    }
}

/// Reads a JSONL file as it grows, a bounded chunk at a time.
struct Tail {
    path: Option<PathBuf>,
    offset: u64,
    identity: Option<(u64, u64)>,
    skip_partial: bool,
    modified: Option<SystemTime>,
    has_more: bool,
}

impl Tail {
    fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            offset: 0,
            identity: None,
            skip_partial: false,
            modified: None,
            has_more: false,
        }
    }

    fn rewind(&mut self) {
        self.offset = 0;
        self.skip_partial = false;
        self.has_more = false;
    }

    fn read_new_lines(&mut self) -> Vec<String> {
        self.has_more = false;
        let Some(path) = &self.path else {
            return Vec::new();
        };
        let Ok(mut file) = File::open(path) else {
            return Vec::new();
        };
        let Ok(metadata) = file.metadata() else {
            return Vec::new();
        };
        if !metadata.is_file() {
            return Vec::new();
        }
        self.modified = metadata.modified().ok();
        let identity = file_identity(&metadata);
        let size = metadata.len();
        // A replaced or truncated file starts again.
        if self.identity.is_some_and(|known| known != identity) || size < self.offset {
            self.rewind();
        }
        self.identity = Some(identity);
        if size <= self.offset {
            return Vec::new();
        }
        let mut buffer = Vec::new();
        if file.seek(SeekFrom::Start(self.offset)).is_err()
            || (&mut file)
                .take(MAX_READ_BYTES as u64)
                .read_to_end(&mut buffer)
                .is_err()
            || buffer.is_empty()
        {
            return Vec::new();
        }
        let Some(last) = buffer.iter().rposition(|byte| *byte == b'\n') else {
            return if buffer.len() < MAX_READ_BYTES {
                Vec::new()
            } else {
                self.skip_oversized(&mut file, &buffer, size)
            };
        };
        self.offset += last as u64 + 1;
        self.has_more = self.offset < size;
        let text = String::from_utf8_lossy(&buffer[..last]);
        let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        if std::mem::take(&mut self.skip_partial) && !lines.is_empty() {
            lines.remove(0);
        }
        lines.retain(|line| !line.trim().is_empty());
        lines
    }

    // One record beyond a read, such as a huge tool output: scan to its end
    // so the cursor never stalls, and keep only the fields that matter.
    fn skip_oversized(&mut self, file: &mut File, head: &[u8], size: u64) -> Vec<String> {
        let mut position = self.offset + head.len() as u64;
        let limit = size.min(self.offset + MAX_OVERSIZE_SCAN_BYTES);
        let mut chunk = vec![0; OVERSIZE_SCAN_CHUNK];
        let mut tail_text = String::new();
        while position < limit {
            let wanted = usize::try_from((limit - position).min(OVERSIZE_SCAN_CHUNK as u64))
                .unwrap_or(OVERSIZE_SCAN_CHUNK);
            let read = match file.read(&mut chunk[..wanted]) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            if let Some(newline) = chunk[..read].iter().position(|byte| *byte == b'\n') {
                tail_text.push_str(&String::from_utf8_lossy(&chunk[..newline]));
                self.offset = position + newline as u64 + 1;
                self.has_more = self.offset < size;
                if std::mem::take(&mut self.skip_partial) {
                    return Vec::new();
                }
                let head = String::from_utf8_lossy(&head[..head.len().min(64 * 1024)]);
                return summarize_oversized(&head, keep_end(&tail_text))
                    .into_iter()
                    .collect();
            }
            tail_text.push_str(&String::from_utf8_lossy(&chunk[..read]));
            tail_text = keep_end(&tail_text).to_owned();
            position += read as u64;
        }
        // Past the scan cap: drop the rest of the record once its newline comes.
        if position >= self.offset + MAX_OVERSIZE_SCAN_BYTES && position < size {
            self.offset = position;
            self.skip_partial = true;
            self.has_more = true;
        }
        Vec::new()
    }
}

fn keep_end(text: &str) -> &str {
    let mut start = text.len().saturating_sub(16_384);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn summarize_oversized(head: &str, tail: &str) -> Option<String> {
    let find = |pattern: &Regex| {
        pattern
            .captures(head)
            .or_else(|| pattern.captures(tail))
            .map(|captures| captures[1].to_owned())
    };
    let [step, kind, source, status, created_at] = &*OVERSIZE_FIELDS;
    let kind = find(kind)?;
    let mut row = Map::new();
    if let Some(step) = find(step).and_then(|step| step.parse::<i64>().ok()) {
        row.insert("step_index".into(), step.into());
    }
    row.insert("type".into(), kind.into());
    for (key, pattern) in [
        ("source", source),
        ("status", status),
        ("created_at", created_at),
    ] {
        if let Some(value) = find(pattern) {
            row.insert(key.into(), value.into());
        }
    }
    let id = subagent_id_of(&Value::String(head.to_owned()))
        .or_else(|| subagent_id_of(&Value::String(tail.to_owned())));
    let content = match id {
        Some(id) => serde_json::json!({ "conversationId": id }).to_string(),
        None => "[Antigravity record output truncated in Patterm]".into(),
    };
    row.insert("content".into(), content.into());
    Some(Value::Object(row).to_string())
}

fn file_identity(metadata: &std::fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        (metadata.dev(), metadata.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        (0, 0)
    }
}
