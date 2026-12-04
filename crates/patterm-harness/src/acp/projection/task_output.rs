//! An Antigravity task's output for the task drawer: a background command's
//! tool text, a workflow's phases and agents, a swarm's message board, or a
//! subagent's own transcript, as `AntigravityTaskOutput.ts` and
//! `AcpProviderService.taskOutput` read them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use patterm_history::Provider;
use serde_json::{Map, Value, json};

use super::AcpProjection;
use super::task_workflow::parse_workflow_log;
use crate::acp::receipt::is_conversation_id;
use crate::acp::subagents::{WorkflowLog, subagent_id_of};
use crate::acp::{AcpDriver, AcpTask, AgentTask, TaskStatus};
use crate::task_output::{self, TaskOutput, TaskOutputError, missing};

/// What the drawer's read needs from the live session, taken under its lock
/// so the files can then be read without it.
#[derive(Debug, Clone)]
pub struct AcpTaskQuery {
    /// agy's `brain` directory.
    pub brain: PathBuf,
    /// The native session id, once agy has given one.
    pub session_id: Option<String>,
    /// The session started this task.
    pub owned: bool,
    /// A workflow's or swarm's title and settled status.
    pub meta: Option<WorkflowMeta>,
    /// A command's output, from its tool row.
    pub tool_text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkflowMeta {
    pub title: Option<String>,
    /// `running`, `completed`, `failed` or `stopped`.
    pub status: Option<&'static str>,
}

impl AcpProjection {
    /// A tool row's output: its raw output's text, or the row's text.
    pub fn tool_output(&self, task_id: &str) -> String {
        let Some(row) = self.transcript.get(task_id) else {
            return String::new();
        };
        let raw = row
            .tool
            .as_ref()
            .and_then(|tool| tool.state.as_ref())
            .and_then(|state| state.get("output"))
            .map(crate::acp::updates::raw_output_text)
            .unwrap_or_default();
        if raw.is_empty() {
            row.text.clone()
        } else {
            raw
        }
    }

    pub fn task_query(&self, driver: &AcpDriver, brain: &Path, task_id: &str) -> AcpTaskQuery {
        let snapshot = driver.snapshot();
        let meta = snapshot.tasks.iter().find_map(|task| match task {
            AcpTask::Agent(AgentTask::Workflow {
                id, label, status, ..
            }) if id == task_id => Some(WorkflowMeta {
                title: Some(label.clone()),
                status: Some(match status {
                    TaskStatus::Failed => "failed",
                    TaskStatus::Stopped => "stopped",
                    TaskStatus::Completed => "completed",
                    TaskStatus::Pending | TaskStatus::Running => "running",
                }),
            }),
            AcpTask::Agent(AgentTask::Swarm { id, label, .. }) if id == task_id => {
                Some(WorkflowMeta {
                    title: Some(label.clone()),
                    status: None,
                })
            }
            _ => None,
        });
        AcpTaskQuery {
            brain: brain.to_path_buf(),
            session_id: snapshot.session_id,
            owned: driver.owns_task(task_id),
            meta,
            tool_text: if task_id.starts_with("tool:") {
                self.tool_output(task_id)
            } else {
                String::new()
            },
        }
    }
}

/// The output of `task_id`: what's new `since` a previous read, or the
/// transcript page before `cursor`.
pub async fn read_task_output(
    query: AcpTaskQuery,
    task_id: &str,
    since: Option<&str>,
    cursor: Option<&str>,
) -> Result<TaskOutput, TaskOutputError> {
    if task_id.starts_with("tool:") {
        return Ok(if query.tool_text.is_empty() {
            missing()
        } else {
            task_output::text(query.tool_text.clone(), false, since)
        });
    }
    let session = query
        .session_id
        .clone()
        .filter(|session| !session.is_empty());
    if let Some(step) = task_id.strip_prefix("wf:").filter(|step| is_step(step)) {
        let Some(session) = session else {
            return Ok(missing());
        };
        let (step, owned, meta) = (step.to_owned(), query.owned, query.meta.clone());
        let workflow = blocking(move || {
            let paths = workflow_paths(&query.brain, &session, &step);
            let (log, output) = (
                std::fs::read_to_string(&paths.0).ok(),
                std::fs::read_to_string(&paths.1).ok(),
            );
            if !owned && log.is_none() && output.is_none() {
                return Err(TaskOutputError::NotOwned(
                    "That workflow does not belong to this session",
                ));
            }
            if log.is_none() && output.is_none() && meta.is_none() {
                return Ok(None);
            }
            let meta = meta.unwrap_or_default();
            Ok(Some(parse_workflow_log(
                &query.brain,
                &log.unwrap_or_default(),
                &output.unwrap_or_default(),
                meta.title.as_deref(),
                meta.status,
            )))
        })
        .await??;
        return Ok(workflow.map_or_else(missing, |workflow| task_output::workflow(workflow, since)));
    }
    if let Some(swarm) = task_id
        .strip_prefix("swarm:")
        .filter(|id| is_conversation_id(id))
    {
        if session.as_deref() != Some(swarm) && !query.owned {
            return Err(TaskOutputError::NotOwned(
                "That swarm does not belong to this session",
            ));
        }
        let swarm = swarm.to_owned();
        let board = blocking(move || read_board(&query.brain, &swarm)).await?;
        return Ok(board.map_or_else(missing, |board| task_output::board(board, since)));
    }
    let owned = query.owned || {
        let (brain, id) = (query.brain.clone(), task_id.to_owned());
        match session {
            Some(session) => {
                blocking(move || parent_subagent_ids(&brain, &session).contains(&id)).await?
            }
            None => false,
        }
    };
    if !owned {
        return Err(TaskOutputError::NotOwned(
            "That subagent does not belong to this session",
        ));
    }
    if !is_conversation_id(task_id) {
        return Err(TaskOutputError::InvalidTaskId);
    }
    task_output::transcript(
        Provider::Agy,
        transcript_path(&query.brain, task_id),
        task_id,
        since,
        cursor,
        true,
    )
    .await
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, TaskOutputError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| TaskOutputError::Io(std::io::Error::other(error.to_string())))
}

fn is_step(step: &str) -> bool {
    (1..=12).contains(&step.len()) && step.bytes().all(|byte| byte.is_ascii_digit())
}

fn generated(brain: &Path, session: &str) -> PathBuf {
    brain.join(session).join(".system_generated")
}

fn transcript_path(brain: &Path, conversation: &str) -> PathBuf {
    generated(brain, conversation)
        .join("logs")
        .join("transcript.jsonl")
}

pub(super) fn has_transcript(brain: &Path, conversation: &str) -> bool {
    is_conversation_id(conversation) && transcript_path(brain, conversation).exists()
}

// A workflow's log and, failing that, its step output.
fn workflow_paths(brain: &Path, session: &str, step: &str) -> (PathBuf, PathBuf) {
    let base = generated(brain, session);
    (
        base.join("tasks").join(format!("task-{step}.log")),
        base.join("steps").join(step).join("output.txt"),
    )
}

fn read_json(path: &Path) -> Value {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .map(|text| {
            text.lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// A swarm's members and message board.
fn read_board(brain: &Path, session: &str) -> Option<Value> {
    let directory = generated(brain, session).join("swarm");
    let (swarm_file, members_file, board_file) = (
        directory.join("swarm.json"),
        directory.join("members.json"),
        directory.join("board.jsonl"),
    );
    if !swarm_file.exists() && !members_file.exists() && !board_file.exists() {
        return None;
    }
    let swarm = read_json(&swarm_file);
    let mut messages: Vec<(f64, Value)> = read_jsonl(&board_file)
        .into_iter()
        .enumerate()
        .filter(|(_, row)| row.is_object())
        .map(|(position, row)| {
            let text = |key: &str| {
                row.get(key)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
            };
            #[expect(clippy::cast_precision_loss, reason = "a line count")]
            let seq = row
                .get("seq")
                .and_then(Value::as_f64)
                .filter(|seq| seq.is_finite())
                .unwrap_or((position + 1) as f64);
            let mut message = Map::new();
            message.insert("seq".into(), json!(seq));
            message.insert(
                "agent".into(),
                json!(
                    row.get("agent")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                ),
            );
            for key in ["time", "kind"] {
                if let Some(value) = text(key) {
                    message.insert(key.into(), json!(value));
                }
            }
            message.insert(
                "text".into(),
                json!(row.get("text").and_then(Value::as_str).unwrap_or_default()),
            );
            (seq, Value::Object(message))
        })
        .collect();
    messages.sort_by(|a, b| a.0.total_cmp(&b.0));
    let latest = messages.iter().map(|(seq, _)| *seq).fold(0.0, f64::max);
    let members_data = read_json(&members_file);
    let members: Vec<Value> = members_data
        .get("members")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, entry)| {
            let entry = entry.as_object()?;
            let text = |key: &str| {
                entry
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
            };
            let upper = |key: &str| text(key).unwrap_or_default().to_uppercase();
            let conversation = text("conversation_id").unwrap_or_default();
            let wait_since = entry
                .get("wait_since")
                .and_then(Value::as_f64)
                .filter(|since| since.is_finite());
            let (desired, phase) = (upper("desired_state"), upper("phase"));
            let status = if entry.get("killed") == Some(&Value::Bool(true)) {
                "killed"
            } else if desired == "STOPPED" || phase == "STOPPED" {
                "stopped"
            } else if phase == "WAITING"
                || phase == "IDLE"
                || wait_since.is_some_and(|since| since > 0.0 && since >= latest)
            {
                "waiting"
            } else {
                "working"
            };
            let inspectable = !conversation.is_empty()
                && conversation != session
                && has_transcript(brain, conversation);
            let mut member = Map::new();
            member.insert("name".into(), json!(name));
            if let Some(role) = entry.get("role").and_then(Value::as_str) {
                member.insert("role".into(), json!(role));
            }
            if let Some(model) = text("applied_model").or_else(|| text("model")) {
                member.insert("model".into(), json!(model));
            }
            member.insert("status".into(), json!(status));
            if inspectable {
                member.insert("taskId".into(), json!(conversation));
            }
            member.insert("inspectable".into(), json!(inspectable));
            if let Some(since) = wait_since {
                member.insert("waitSince".into(), json!(since));
            }
            if let Some(mode) = text("workspace_mode") {
                member.insert("workspaceMode".into(), json!(mode));
            }
            Some(Value::Object(member))
        })
        .collect();
    let mut board = Map::new();
    let title = members_data
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty());
    for (key, value) in [
        ("title", title),
        (
            "swarmId",
            swarm
                .get("swarm_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty()),
        ),
        (
            "backend",
            swarm
                .get("backend")
                .and_then(Value::as_str)
                .filter(|backend| !backend.is_empty()),
        ),
    ] {
        if let Some(value) = value {
            board.insert(key.into(), json!(value));
        }
    }
    board.insert("members".into(), Value::Array(members));
    board.insert(
        "messages".into(),
        messages.into_iter().map(|(_, message)| message).collect(),
    );
    Some(Value::Object(board))
}

/// Subagent, workflow child and swarm worker conversations a session
/// started, read from its files, so ownership holds after a host restart.
fn parent_subagent_ids(brain: &Path, parent: &str) -> HashSet<String> {
    let mut ids = HashSet::new();
    let mut add = |candidate: Option<String>| {
        if let Some(candidate) = candidate.filter(|id| id != parent && is_conversation_id(id)) {
            ids.insert(candidate);
        }
    };
    if !is_conversation_id(parent) {
        return ids;
    }
    // Each invoke_subagent call's result names the child it started.
    let mut pending: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    for row in read_jsonl(&transcript_path(brain, parent)) {
        let field = |key: &str| row.get(key).and_then(Value::as_str);
        match (field("type"), field("source")) {
            (Some("USER_INPUT"), Some("USER_EXPLICIT")) => pending.clear(),
            (Some("PLANNER_RESPONSE"), Some("MODEL")) => {
                if let Some(calls) = row.get("tool_calls").and_then(Value::as_array) {
                    pending.extend(calls.iter().filter(|call| call.is_object()).map(|call| {
                        call.get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    }));
                }
            }
            // A result takes the oldest call still waiting for one.
            (Some("GENERIC"), Some("MODEL"))
                if pending.pop_front().as_deref() == Some("invoke_subagent") =>
            {
                add(row.get("content").and_then(subagent_id_of));
            }
            _ => {}
        }
    }
    let base = generated(brain, parent);
    for entry in std::fs::read_dir(base.join("tasks"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_log = name
            .strip_prefix("task-")
            .and_then(|rest| rest.strip_suffix(".log"))
            .is_some_and(|step| !step.is_empty() && step.bytes().all(|byte| byte.is_ascii_digit()));
        if is_log && let Ok(log) = std::fs::read_to_string(entry.path()) {
            for agent in WorkflowLog::parse(&log, "", None).agents {
                add(agent.conversation_id);
            }
        }
    }
    let members = read_json(&base.join("swarm").join("members.json"));
    for member in members
        .get("members")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(_, member)| member)
    {
        add(member
            .get("conversation_id")
            .and_then(Value::as_str)
            .map(str::to_owned));
    }
    for entry in std::fs::read_dir(base.join("subagents"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if entry.path().extension().is_some_and(|ext| ext == "json") {
            add(read_json(&entry.path())
                .get("conversationId")
                .and_then(Value::as_str)
                .map(str::to_owned));
        }
    }
    ids
}
