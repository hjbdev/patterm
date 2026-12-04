use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::{AgentTask, TaskStatus, Tracker, Workflow, file_size, regex};
use crate::acp::receipt::is_conversation_id;

impl Tracker {
    pub(super) fn register_workflow(&mut self, step: &str, label: &str) {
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

    pub(super) fn sync_workflows(&mut self) {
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

    pub(super) fn sync_swarm(&mut self) {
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
