//! A Claude workflow's phases, agents, logs and result for the task drawer:
//! the projection's live state merged with what Claude wrote to the task's
//! `.output` and to the run's record, as `buildClaudeWorkflowOutput` merges
//! them.

use serde_json::{Map, Value, json};

use super::task_output::{ClaudeTaskLocation, is_task_id, workflow_agent_file};
use super::{LiveWorkflow, LiveWorkflowAgent};

pub(super) fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
}

pub(super) fn number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

// `String(value ?? '')`, lowercased.
fn lowered(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.to_lowercase(),
        Some(other) => other.to_string().to_lowercase(),
    }
}

fn agent_state(value: Option<&str>) -> &'static str {
    match value.unwrap_or_default().to_lowercase().as_str() {
        "done" | "completed" | "success" => "completed",
        "failed" | "error" | "stopped" | "killed" => "failed",
        "start" | "running" | "in_progress" | "started" => "running",
        _ => "pending",
    }
}

fn state_rank(state: &str) -> u8 {
    match state {
        "completed" | "failed" => 3,
        "running" => 2,
        _ => 1,
    }
}

fn workflow_status(value: Option<&Value>, fallback: &'static str) -> &'static str {
    match lowered(value).as_str() {
        "failed" | "error" => "failed",
        "stopped" | "killed" | "cancelled" => "stopped",
        "completed" | "done" | "success" => "completed",
        "running" | "started" => "running",
        _ => fallback,
    }
}

fn format_result(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => (!text.trim().is_empty()).then(|| text.clone()),
        Value::Null => None,
        other => serde_json::to_string_pretty(other).ok(),
    }
}

struct Merged {
    agent: LiveWorkflowAgent,
    state: &'static str,
}

/// A workflow's phases, agents, logs and result: the live state first, then
/// what Claude wrote to `.output` and to the run's record.
pub(super) fn build_workflow(
    location: &ClaudeTaskLocation,
    live: Option<&LiveWorkflow>,
    output: Option<&Map<String, Value>>,
    run: Option<&Map<String, Value>>,
    run_id: Option<&str>,
) -> Value {
    let progress_of = |record: Option<&Map<String, Value>>| -> Vec<Value> {
        record
            .and_then(|record| {
                record
                    .get("workflowProgress")
                    .and_then(Value::as_array)
                    .or_else(|| record.get("workflow_progress").and_then(Value::as_array))
            })
            .cloned()
            .unwrap_or_default()
    };
    let progress: Vec<Value> = progress_of(output)
        .into_iter()
        .chain(progress_of(run))
        .collect();

    let mut phases: Vec<(f64, String)> = Vec::new();
    let upsert_phase = |phases: &mut Vec<(f64, String)>, index: f64, title: Option<&str>| {
        let cleaned = title.map(str::trim).filter(|title| !title.is_empty());
        match phases.iter_mut().find(|(existing, _)| *existing == index) {
            Some((_, existing)) => {
                if let Some(cleaned) = cleaned {
                    *existing = cleaned.to_owned();
                }
            }
            None => phases.push((
                index,
                cleaned.map_or_else(|| format!("Phase {index}"), str::to_owned),
            )),
        }
    };
    if let Some(list) = run
        .and_then(|run| run.get("phases"))
        .and_then(Value::as_array)
    {
        for (position, phase) in list.iter().enumerate() {
            if phase.is_object() {
                #[expect(clippy::cast_precision_loss, reason = "a phase count")]
                let index = number(phase.get("index")).unwrap_or((position + 1) as f64);
                upsert_phase(&mut phases, index, text(phase.get("title")).as_deref());
            }
        }
    }
    for phase in live.map(|live| live.phases.as_slice()).unwrap_or_default() {
        upsert_phase(&mut phases, phase.index, Some(&phase.title));
    }
    for row in &progress {
        if row.get("type").and_then(Value::as_str) == Some("workflow_phase") {
            #[expect(clippy::cast_precision_loss, reason = "a phase count")]
            let index = number(row.get("index")).unwrap_or((phases.len() + 1) as f64);
            upsert_phase(&mut phases, index, text(row.get("title")).as_deref());
        }
    }

    let mut merged: Vec<Merged> = Vec::new();
    let mut merge = |entry: LiveWorkflowAgent| {
        let state = agent_state(entry.state.as_deref());
        let existing = merged.iter_mut().find(|candidate| {
            (entry.agent_id.is_some() && candidate.agent.agent_id == entry.agent_id)
                || (candidate.agent.label == entry.label
                    && candidate.agent.phase_index == entry.phase_index
                    && candidate.agent.index == entry.index)
        });
        let Some(existing) = existing else {
            merged.push(Merged {
                agent: entry,
                state,
            });
            return;
        };
        let agent = &mut existing.agent;
        for (target, value) in [
            (&mut agent.agent_id, &entry.agent_id),
            (&mut agent.model, &entry.model),
            (&mut agent.phase_title, &entry.phase_title),
            (&mut agent.prompt_preview, &entry.prompt_preview),
            (&mut agent.prompt_framed, &entry.prompt_framed),
        ] {
            if value.as_ref().is_some_and(|value| !value.is_empty()) {
                target.clone_from(value);
            }
        }
        if entry.phase_index.is_some() {
            agent.phase_index = entry.phase_index;
        }
        if entry.result_preview.is_some() {
            agent.result_preview.clone_from(&entry.result_preview);
        }
        for (target, value) in [
            (&mut agent.duration_ms, entry.duration_ms),
            (&mut agent.tokens, entry.tokens),
            (&mut agent.tool_calls, entry.tool_calls),
        ] {
            if value.is_some() {
                *target = value;
            }
        }
        if state_rank(state) >= state_rank(existing.state) {
            existing.state = state;
            if entry.state.as_ref().is_some_and(|state| !state.is_empty()) {
                existing.agent.state.clone_from(&entry.state);
            }
        }
    };
    for agent in live.map(|live| live.agents.clone()).unwrap_or_default() {
        merge(agent);
    }
    for row in &progress {
        if row.get("type").and_then(Value::as_str) != Some("workflow_agent") {
            continue;
        }
        let agent_id = text(row.get("agentId"));
        merge(LiveWorkflowAgent {
            index: number(row.get("index")),
            label: text(row.get("label"))
                .or_else(|| agent_id.clone())
                .unwrap_or_else(|| "Agent".into()),
            phase_index: number(row.get("phaseIndex")),
            phase_title: text(row.get("phaseTitle")),
            agent_id,
            model: text(row.get("model")),
            state: text(row.get("state")),
            prompt_preview: text(row.get("promptPreview")),
            tokens: number(row.get("tokens")),
            tool_calls: number(row.get("toolCalls")),
            duration_ms: number(row.get("durationMs")),
            result_preview: text(row.get("resultPreview")),
            ..LiveWorkflowAgent::default()
        });
    }
    for agent in &merged {
        if let Some(index) = agent.agent.phase_index
            && !phases.iter().any(|(existing, _)| *existing == index)
        {
            upsert_phase(&mut phases, index, agent.agent.phase_title.as_deref());
        }
    }

    let run_id = run_id.filter(|run_id| is_task_id(run_id));
    let transcript_dir = live.and_then(|live| live.transcript_dir.as_deref());
    let agents: Vec<Value> = merged
        .iter()
        .enumerate()
        .map(|(position, Merged { agent, state })| {
            let agent_id = agent.agent_id.as_deref().filter(|id| is_task_id(id));
            let inspectable = run_id
                .zip(agent_id)
                .and_then(|(run_id, agent_id)| {
                    workflow_agent_file(location, run_id, agent_id, transcript_dir)
                })
                .is_some();
            #[expect(clippy::cast_precision_loss, reason = "an agent count")]
            let fallback = format!(
                "agent-{}-{}",
                agent.phase_index.unwrap_or(0.0),
                agent.index.unwrap_or((position + 1) as f64)
            );
            let mut row = Map::new();
            row.insert("id".into(), json!(agent_id.map_or(fallback, str::to_owned)));
            row.insert("label".into(), json!(agent.label));
            if let Some(index) = agent.phase_index {
                row.insert("phaseIndex".into(), json!(index));
            }
            let filled = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
            if let Some(title) = filled(&agent.phase_title) {
                row.insert("phaseTitle".into(), json!(title));
            }
            if let Some(model) = filled(&agent.model) {
                row.insert("model".into(), json!(model));
            }
            row.insert("state".into(), json!(state));
            for (key, value) in [
                ("durationMs", agent.duration_ms),
                ("tokens", agent.tokens),
                ("toolCalls", agent.tool_calls),
            ] {
                if let Some(value) = value {
                    row.insert(key.into(), json!(value));
                }
            }
            if let Some(prompt) = filled(&agent.prompt_preview) {
                row.insert("prompt".into(), json!(prompt));
            }
            if let Some(result) = filled(&agent.result_preview) {
                row.insert("result".into(), json!(result));
            }
            if inspectable && let (Some(run_id), Some(agent_id)) = (run_id, agent_id) {
                row.insert(
                    "taskId".into(),
                    json!(format!("wf-agent:{run_id}:{agent_id}")),
                );
            }
            row.insert("inspectable".into(), json!(inspectable));
            Value::Object(row)
        })
        .collect();

    let disk_status = run
        .filter(|run| run.contains_key("status"))
        .map(|run| workflow_status(run.get("status"), "completed"));
    let output_finished = if output
        .is_some_and(|output| output.contains_key("result") || output.contains_key("logs"))
    {
        "completed"
    } else {
        "running"
    };
    let status: String = match live {
        Some(live) if live.status != "running" => live.status.clone(),
        _ => disk_status
            .map(str::to_owned)
            .or_else(|| live.map(|live| live.status.clone()))
            .unwrap_or_else(|| output_finished.into()),
    };

    phases.sort_by(|a, b| a.0.total_cmp(&b.0));
    let phases: Vec<Value> = phases
        .into_iter()
        .map(|(index, title)| {
            let members: Vec<&str> = agents
                .iter()
                .filter(|agent| agent.get("phaseIndex").and_then(Value::as_f64) == Some(index))
                .filter_map(|agent| agent.get("state").and_then(Value::as_str))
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

    let raw_logs = run
        .and_then(|run| run.get("logs"))
        .and_then(Value::as_array)
        .or_else(|| {
            output
                .and_then(|output| output.get("logs"))
                .and_then(Value::as_array)
        });
    let logs: Vec<String> = raw_logs
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|entry| match entry {
            Value::String(text) => text.clone(),
            other => format_result(Some(other)).unwrap_or_default(),
        })
        .filter(|entry| !entry.is_empty())
        .collect();
    let result = format_result(
        run.and_then(|run| run.get("result"))
            .filter(|value| !value.is_null())
            .or_else(|| output.and_then(|output| output.get("result"))),
    );
    let title = live
        .and_then(|live| live.workflow_name.clone())
        .or_else(|| text(run.and_then(|run| run.get("workflowName"))))
        .or_else(|| live.and_then(|live| live.description.clone()));
    let summary = text(run.and_then(|run| run.get("summary")))
        .or_else(|| text(output.and_then(|output| output.get("summary"))))
        .or_else(|| live.and_then(|live| live.summary.clone()));
    let total = |key: &str, live_value: Option<f64>| {
        number(run.and_then(|run| run.get(key)))
            .or_else(|| number(output.and_then(|output| output.get(key))))
            .or(live_value)
    };

    let mut workflow = Map::new();
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        workflow.insert("title".into(), json!(title));
    }
    workflow.insert("status".into(), json!(status));
    workflow.insert("phases".into(), Value::Array(phases));
    workflow.insert("agents".into(), Value::Array(agents));
    if !logs.is_empty() {
        workflow.insert("logs".into(), json!(logs));
    }
    if let Some(result) = result {
        workflow.insert("result".into(), json!(result));
    }
    let duration = number(run.and_then(|run| run.get("durationMs")))
        .or_else(|| live.and_then(|live| live.duration_ms));
    if let Some(duration) = duration {
        workflow.insert("durationMs".into(), json!(duration));
    }
    if let Some(tokens) = total("totalTokens", live.and_then(|live| live.total_tokens)) {
        workflow.insert("totalTokens".into(), json!(tokens));
    }
    if let Some(calls) = total(
        "totalToolCalls",
        live.and_then(|live| live.total_tool_calls),
    ) {
        workflow.insert("totalToolCalls".into(), json!(calls));
    }
    if let Some(summary) = summary.filter(|summary| !summary.is_empty()) {
        workflow.insert("summary".into(), json!(summary));
    }
    Value::Object(workflow)
}
