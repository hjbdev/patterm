//! An Antigravity workflow's phases, agents, logs and result from its task
//! log, as `parseAntigravityWorkflowLog` reads them for the task drawer.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::task_output::has_transcript;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("patterns are literals checked by the golden tests")
}

static HEADER: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"(?m)^Workflow "([^"]+)" (completed|failed|stopped)\."#));
static OUTPUT: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:^|\r?\n)Output:\r?\n((?s:.*))$"));
static PHASE: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^\[phase\]\s+(.+)$"));
static AGENT_DONE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)^\[agent:([^\]]+)\]\s*(.+?):\s*(done|completed|running|started|pending|failed|error|skipped)(?:\s*\(([A-Za-z0-9_-]{1,128})\))?(?::\s*((?s:.*)))?$",
    )
});
static AGENT_START: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)^\[agent:([^\]]+)\]\s*(.+?)(?:\s*\(([A-Za-z0-9_-]{1,128})\))?$"));

struct Agent {
    id: String,
    label: String,
    phase: Option<(usize, String)>,
    state: &'static str,
    result: Option<String>,
    task_id: Option<String>,
    inspectable: bool,
    // Not yet matched to a conversation id.
    unidentified: bool,
}

impl Agent {
    fn to_json(&self) -> Value {
        let mut row = Map::new();
        row.insert("id".into(), json!(self.id));
        row.insert("label".into(), json!(self.label));
        if let Some((index, title)) = &self.phase {
            row.insert("phaseIndex".into(), json!(index));
            row.insert("phaseTitle".into(), json!(title));
        }
        row.insert("state".into(), json!(self.state));
        if let Some(result) = &self.result {
            row.insert("result".into(), json!(result));
        }
        if let Some(task_id) = &self.task_id {
            row.insert("taskId".into(), json!(task_id));
        }
        row.insert("inspectable".into(), json!(self.inspectable));
        Value::Object(row)
    }
}

// A quoted JSON string is shown as its text.
fn unquote(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        return serde_json::from_str::<String>(trimmed).unwrap_or_else(|_| trimmed.to_owned());
    }
    trimmed.to_owned()
}

/// A workflow's phases, agents, logs and result from its task log, or the
/// `Logs:` section of its step output.
pub(super) fn parse_workflow_log(
    brain: &Path,
    log: &str,
    output: &str,
    title: Option<&str>,
    settled: Option<&'static str>,
) -> Value {
    let header = HEADER.captures(output);
    let body = if log.is_empty() {
        output
            .find("\nLogs:\n")
            .map_or("", |index| &output[index + "\nLogs:\n".len()..])
    } else {
        log
    };
    let mut section = body;
    let mut result = None;
    if let Some(captures) = OUTPUT.captures(if body.is_empty() { output } else { body }) {
        if !body.is_empty() {
            section = &body[..captures.get(0).map_or(0, |whole| whole.start())];
        }
        result = Some(captures[1].trim().to_owned()).filter(|text| !text.is_empty());
    }
    let mut phases: Vec<String> = Vec::new();
    let mut agents: Vec<Agent> = Vec::new();
    let mut logs = Vec::new();
    for raw in section.lines() {
        let trimmed = raw.trim();
        let line = trimmed
            .strip_prefix('-')
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .map_or(trimmed, str::trim_start);
        if line.is_empty() {
            continue;
        }
        if let Some(captures) = PHASE.captures(line) {
            phases.push(captures[1].trim().to_owned());
            continue;
        }
        let phase = phases.last().map(|title| (phases.len(), title.clone()));
        let current = phase.as_ref().map(|(index, _)| *index);
        let identified = |agents: &[Agent], label: &str| {
            agents.iter().position(|agent| {
                agent.unidentified
                    && agent.label == label
                    && agent.phase.as_ref().map(|(index, _)| *index) == current
            })
        };
        if let Some(captures) = AGENT_DONE.captures(line) {
            let label = captures[2].trim().to_owned();
            let state = match captures[3].to_lowercase().as_str() {
                "done" | "completed" => "completed",
                "failed" | "error" => "failed",
                "running" | "started" => "running",
                _ => "pending",
            };
            let id = captures.get(4).map(|id| id.as_str().to_owned());
            let agent_result = captures
                .get(5)
                .map(|text| unquote(text.as_str()))
                .filter(|text| !text.is_empty());
            let inspectable = id.as_deref().is_some_and(|id| has_transcript(brain, id));
            let existing = match &id {
                Some(id) => agents
                    .iter()
                    .position(|agent| !agent.unidentified && agent.id == *id)
                    .or_else(|| identified(&agents, &label)),
                None => identified(&agents, &label),
            };
            match existing {
                Some(index) => {
                    let agent = &mut agents[index];
                    if let Some(id) = &id {
                        agent.unidentified = false;
                        agent.id.clone_from(id);
                    }
                    agent.state = state;
                    if agent_result.is_some() {
                        agent.result = agent_result;
                    }
                    if inspectable && id.is_some() {
                        agent.task_id.clone_from(&id);
                    }
                    agent.inspectable = inspectable;
                }
                None => agents.push(Agent {
                    id: id
                        .clone()
                        .unwrap_or_else(|| format!("agy-agent-{}", agents.len() + 1)),
                    label,
                    phase,
                    state,
                    result: agent_result,
                    task_id: id.clone().filter(|_| inspectable),
                    inspectable,
                    unidentified: id.is_none(),
                }),
            }
            continue;
        }
        if let Some(captures) = AGENT_START.captures(line) {
            let id = captures.get(3).map(|id| id.as_str().to_owned());
            let duplicate = id.as_ref().is_some_and(|id| {
                agents
                    .iter()
                    .any(|agent| !agent.unidentified && agent.id == *id)
            });
            if !duplicate {
                let inspectable = id.as_deref().is_some_and(|id| has_transcript(brain, id));
                agents.push(Agent {
                    id: id
                        .clone()
                        .unwrap_or_else(|| format!("agy-agent-{}", agents.len() + 1)),
                    label: captures[2].trim().to_owned(),
                    phase,
                    state: "running",
                    result: None,
                    task_id: id.clone().filter(|_| inspectable),
                    inspectable,
                    unidentified: id.is_none(),
                });
            }
            continue;
        }
        logs.push(line.to_owned());
    }
    let header_status = header.as_ref().map(|header| match &header[2] {
        "failed" => "failed",
        "stopped" => "stopped",
        _ => "completed",
    });
    let any = |state: &str| agents.iter().any(|agent| agent.state == state);
    let status = match settled {
        Some(status) if status != "running" => status,
        _ => header_status.unwrap_or_else(|| {
            if result.is_some() && !any("running") {
                if any("failed") { "failed" } else { "completed" }
            } else {
                settled.unwrap_or("running")
            }
        }),
    };
    let phases: Vec<Value> = phases
        .iter()
        .enumerate()
        .map(|(position, title)| {
            let index = position + 1;
            let members: Vec<&str> = agents
                .iter()
                .filter(|agent| {
                    agent
                        .phase
                        .as_ref()
                        .is_some_and(|(phase, _)| *phase == index)
                })
                .map(|agent| agent.state)
                .collect();
            let phase_status = if members.contains(&"failed") {
                "failed"
            } else if members.contains(&"running") {
                "running"
            } else if (!members.is_empty() && members.iter().all(|state| *state == "completed"))
                || status == "completed"
            {
                "completed"
            } else {
                "pending"
            };
            json!({ "index": index, "title": title, "status": phase_status })
        })
        .collect();
    let mut workflow = Map::new();
    if let Some(title) = title
        .map(str::to_owned)
        .or_else(|| header.map(|header| header[1].to_owned()))
    {
        workflow.insert("title".into(), json!(title));
    }
    workflow.insert("status".into(), json!(status));
    workflow.insert("phases".into(), Value::Array(phases));
    workflow.insert("agents".into(), agents.iter().map(Agent::to_json).collect());
    if !logs.is_empty() {
        workflow.insert("logs".into(), json!(logs));
    }
    if let Some(result) = result {
        workflow.insert("result".into(), json!(result));
    }
    Value::Object(workflow)
}
