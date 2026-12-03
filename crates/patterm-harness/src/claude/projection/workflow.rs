//! The live state of workflow tasks: their phases and agents from
//! `workflow_progress`, and the run details the launching tool returns. The
//! task drawer reads it, and a workflow's progress detail is built from it.

use std::collections::VecDeque;

use serde::Serialize;
use serde_json::Value;

use crate::claude::{SystemKind, TaskFrame};

// Claude keeps at most 20 tasks; finished workflows past that are forgotten.
const LIMIT: usize = 20;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveWorkflowPhase {
    pub index: f64,
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveWorkflowAgent {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<f64>,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_index: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queued_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_progress_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_framed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveWorkflow {
    pub task_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `running`, `completed`, `failed` or `stopped`.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tool_calls: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<f64>,
    pub phases: Vec<LiveWorkflowPhase>,
    pub agents: Vec<LiveWorkflowAgent>,
}

impl LiveWorkflow {
    fn new(task_id: &str) -> Self {
        Self {
            task_id: task_id.to_owned(),
            run_id: None,
            tool_use_id: None,
            workflow_name: None,
            description: None,
            status: "running".into(),
            output_file: None,
            transcript_dir: None,
            script_path: None,
            summary: None,
            total_tokens: None,
            total_tool_calls: None,
            duration_ms: None,
            phases: Vec::new(),
            agents: Vec::new(),
        }
    }

    /// "Phase · done/N agents", once agents have reported.
    pub(super) fn progress(&self) -> Option<String> {
        if self.agents.is_empty() {
            return None;
        }
        let done = self
            .agents
            .iter()
            .filter(|agent| {
                matches!(
                    agent.state.as_deref(),
                    Some("done" | "completed" | "failed" | "error")
                )
            })
            .count();
        let phase = self
            .phases
            .last()
            .map(|phase| phase.title.clone())
            .or_else(|| {
                self.agents
                    .last()
                    .and_then(|agent| agent.phase_title.clone())
            });
        let prefix = phase.map(|title| format!("{title} · ")).unwrap_or_default();
        Some(format!("{prefix}{done}/{} agents", self.agents.len()))
    }

    fn merge_progress(&mut self, items: &[Value]) {
        for item in items {
            match item.get("type").and_then(Value::as_str) {
                Some("workflow_phase") => {
                    #[expect(clippy::cast_precision_loss, reason = "phase counts are small")]
                    let index = finite(item, "index").unwrap_or((self.phases.len() + 1) as f64);
                    let title = text(item, "title")
                        .filter(|title| !title.trim().is_empty())
                        .unwrap_or_else(|| format!("Phase {index}"));
                    match self.phases.iter_mut().find(|phase| phase.index == index) {
                        Some(phase) => phase.title = title,
                        None => self.phases.push(LiveWorkflowPhase { index, title }),
                    }
                }
                Some("workflow_agent") => self.merge_agent(item),
                _ => {}
            }
        }
    }

    fn merge_agent(&mut self, item: &Value) {
        let index = finite(item, "index");
        let phase_index = finite(item, "phaseIndex");
        let agent_id = text(item, "agentId");
        let label = text(item, "label")
            .or_else(|| agent_id.clone())
            .unwrap_or_else(|| "Agent".into());
        let position = self.agents.iter().position(|agent| {
            (agent_id.is_some() && agent.agent_id == agent_id)
                || (agent.label == label
                    && agent.phase_index == phase_index
                    && agent.index == index)
        });
        let agent = match position {
            Some(position) => &mut self.agents[position],
            None => {
                self.agents.push(LiveWorkflowAgent::default());
                let last = self.agents.len() - 1;
                &mut self.agents[last]
            }
        };
        agent.label = label;
        let number = |key: &str| item.get(key).and_then(Value::as_f64);
        set(&mut agent.index, index);
        set(&mut agent.phase_index, phase_index);
        set(&mut agent.phase_title, text(item, "phaseTitle"));
        set(&mut agent.agent_id, agent_id);
        set(&mut agent.model, text(item, "model"));
        set(&mut agent.state, text(item, "state"));
        set(&mut agent.started_at, number("startedAt"));
        set(&mut agent.queued_at, number("queuedAt"));
        set(&mut agent.last_progress_at, number("lastProgressAt"));
        set(&mut agent.attempt, number("attempt"));
        set(&mut agent.prompt_preview, text(item, "promptPreview"));
        set(&mut agent.prompt_framed, text(item, "promptFramed"));
        set(&mut agent.tokens, number("tokens"));
        set(&mut agent.tool_calls, number("toolCalls"));
        set(&mut agent.duration_ms, number("durationMs"));
        // An empty preview is a real answer here, unlike the other text.
        if let Some(preview) = item.get("resultPreview").and_then(Value::as_str) {
            agent.result_preview = Some(preview.to_owned());
        }
    }
}

#[derive(Default)]
pub(super) struct Workflows {
    states: VecDeque<LiveWorkflow>,
}

impl Workflows {
    pub(super) fn find(&self, task_id: &str, run_id: Option<&str>) -> Option<&LiveWorkflow> {
        self.states
            .iter()
            .find(|state| state.task_id == task_id)
            .or_else(|| {
                run_id.and_then(|run| {
                    self.states
                        .iter()
                        .find(|state| state.run_id.as_deref() == Some(run))
                })
            })
    }

    pub(super) fn get(&self, task_id: &str) -> Option<&LiveWorkflow> {
        self.states.iter().find(|state| state.task_id == task_id)
    }

    fn ensure(&mut self, task_id: &str) -> &mut LiveWorkflow {
        let position = match self
            .states
            .iter()
            .position(|state| state.task_id == task_id)
        {
            Some(position) => position,
            None => {
                self.states.push_back(LiveWorkflow::new(task_id));
                while self.states.len() > LIMIT {
                    match self
                        .states
                        .iter()
                        .position(|state| state.status != "running")
                    {
                        Some(finished) => self.states.remove(finished),
                        None => break,
                    };
                }
                self.states.len() - 1
            }
        };
        &mut self.states[position]
    }

    /// Follows a task frame. Returns the workflow's progress detail when the
    /// frame is its progress, and true for frames that replace the detail
    /// with Claude's own.
    pub(super) fn task(&mut self, kind: &SystemKind, frame: &TaskFrame) -> WorkflowDetail {
        let is_workflow = self.get(&frame.task_id).is_some()
            || matches!(
                frame.task_type.as_deref(),
                Some("local_workflow" | "workflow")
            )
            || frame.workflow_name.is_some()
            || frame.workflow_progress.is_some();
        if !is_workflow {
            return WorkflowDetail::Unchanged;
        }
        let state = self.ensure(&frame.task_id);
        if state.tool_use_id.is_none() {
            state.tool_use_id = frame.tool_use_id.clone().filter(|id| !id.is_empty());
        }
        set(
            &mut state.workflow_name,
            frame.workflow_name.clone().filter(|name| !name.is_empty()),
        );
        set(
            &mut state.description,
            frame.description.clone().filter(|text| !text.is_empty()),
        );
        set(
            &mut state.output_file,
            frame.output_file.clone().filter(|file| !file.is_empty()),
        );
        set(
            &mut state.summary,
            frame.summary.clone().filter(|text| !text.is_empty()),
        );
        if let Some(usage) = &frame.usage {
            let number = |key: &str| usage.get(key).and_then(Value::as_f64);
            set(&mut state.total_tokens, number("total_tokens"));
            set(&mut state.total_tool_calls, number("tool_uses"));
            set(&mut state.duration_ms, number("duration_ms"));
        }
        if let Some(items) = &frame.workflow_progress {
            state.merge_progress(items);
        }
        match kind {
            SystemKind::TaskStarted(_) => {
                state.status = "running".into();
                WorkflowDetail::Unchanged
            }
            SystemKind::TaskProgress(_) => state
                .progress()
                .map_or(WorkflowDetail::Unchanged, WorkflowDetail::Progress),
            SystemKind::TaskUpdated(_) => {
                let patch = frame.patch.clone().unwrap_or_default();
                if let Some(status) = patch.status {
                    state.status = match status.as_str() {
                        "failed" | "completed" => status,
                        "killed" | "stopped" => "stopped".into(),
                        _ => "running".into(),
                    };
                }
                if patch.error.is_some() {
                    WorkflowDetail::Native
                } else {
                    WorkflowDetail::Unchanged
                }
            }
            _ => {
                state.status = match frame.status.as_deref() {
                    Some(status @ ("failed" | "stopped")) => status.into(),
                    _ => "completed".into(),
                };
                if frame
                    .summary
                    .as_ref()
                    .is_some_and(|summary| !summary.is_empty())
                {
                    WorkflowDetail::Native
                } else {
                    WorkflowDetail::Unchanged
                }
            }
        }
    }

    /// The run the workflow tool started. Only its structured result names
    /// the run; the stream's run id names the session task instead.
    pub(super) fn tool_result(
        &mut self,
        tool_use_id: &str,
        structured: Option<&Value>,
        output: &str,
    ) {
        let field = |key: &str| {
            structured
                .and_then(|row| row.get(key))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let task_id = field("taskId").or_else(|| {
            self.states
                .iter()
                .find(|state| state.tool_use_id.as_deref() == Some(tool_use_id))
                .map(|state| state.task_id.clone())
        });
        let Some(task_id) = task_id else {
            return;
        };
        let is_workflow = matches!(
            field("taskType").as_deref(),
            Some("local_workflow" | "workflow")
        ) || field("runId").is_some()
            || self.get(&task_id).is_some();
        if !is_workflow {
            return;
        }
        let state = self.ensure(&task_id);
        if state.tool_use_id.is_none() && !tool_use_id.is_empty() {
            state.tool_use_id = Some(tool_use_id.to_owned());
        }
        set(&mut state.workflow_name, field("workflowName"));
        match field("runId") {
            Some(run) => state.run_id = Some(run),
            None if state.run_id.is_none() => state.run_id = run_id_in(output),
            None => {}
        }
        set(&mut state.transcript_dir, field("transcriptDir"));
        set(&mut state.script_path, field("scriptPath"));
        set(&mut state.summary, field("summary"));
    }
}

pub(super) enum WorkflowDetail {
    Unchanged,
    Progress(String),
    /// Claude's own error or summary now describes the task.
    Native,
}

fn run_id_in(output: &str) -> Option<String> {
    let start = output.find("Run ID:")? + "Run ID:".len();
    let id: String = output[start..]
        .trim_start()
        .chars()
        .take_while(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
        .collect();
    (1..=128).contains(&id.len()).then_some(id)
}

fn finite(item: &Value, key: &str) -> Option<f64> {
    item.get(key)
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

fn text(item: &Value, key: &str) -> Option<String> {
    item.get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn set<T>(slot: &mut Option<T>, value: Option<T>) {
    if value.is_some() {
        *slot = value;
    }
}
