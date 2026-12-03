//! Background work a session started: subagent sessions and shells.

use std::collections::HashSet;

use hyper::Method;
use serde_json::Value;

use super::snapshot::tool_parts;
use super::transport::{component, location};
use super::{OpenCodeError, OpenCodeEvent, OpenCodeSession, rows, subagent_session, text};
use crate::lock;

// How many a snapshot lists.
const TASKS: usize = 20;
// Task drawer page size, and how much of a shell's output it shows.
const TASK_PAGE: usize = 100;
const SHELL_BYTES: u64 = 256 * 1024;

/// A subagent session or background shell started by a tool in the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeTask {
    /// The subagent's session id, or the shell's `sh_…` id.
    pub id: String,
    pub label: String,
    /// `shell`, or the subagent's agent name.
    pub kind: String,
    pub status: TaskStatus,
    /// Shells are never stopped: removing one deletes its output.
    pub stoppable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone)]
pub enum TaskOutput {
    /// A page of a subagent session's own rows, oldest first.
    Messages {
        rows: Vec<Value>,
        cursor: Option<String>,
    },
    /// The end of a background shell's output.
    Text { text: String, truncated: bool },
    /// The daemon no longer has the shell.
    Missing,
}

impl OpenCodeSession {
    /// A subagent session's own rows, or the end of a background shell's
    /// output. Ownership is checked with the daemon, so it still works
    /// after a restart clears what Patterm had cached.
    pub async fn task_output(
        &self,
        task_id: &str,
        cursor: Option<&str>,
    ) -> Result<TaskOutput, OpenCodeError> {
        if task_id.starts_with("sh_") {
            return self.shell_output(task_id).await;
        }
        if !self
            .shared
            .descends_from(&self.cli, task_id, &self.id)
            .await?
        {
            return Err(OpenCodeError::refused(
                "That subagent does not belong to this session",
            ));
        }
        let query = match cursor {
            Some(cursor) => format!("limit={TASK_PAGE}&cursor={}", component(cursor)),
            None => format!("limit={TASK_PAGE}&order=desc"),
        };
        let page = self.shared.page(&self.cli, task_id, &query).await?;
        Ok(TaskOutput::Messages {
            cursor: page.next(TASK_PAGE),
            rows: page.oldest_first(),
        })
    }

    // The daemon keeps a shell and its output file until it is removed,
    // which also deletes the output, so Patterm reads shells but never
    // stops them.
    async fn shell_output(&self, shell_id: &str) -> Result<TaskOutput, OpenCodeError> {
        let route = format!("/api/shell/{}", component(shell_id));
        let query = location(&self.cli.cwd);
        let shell = match self
            .shared
            .get(&self.cli, &format!("{route}?{query}"))
            .await
        {
            Ok(shell) => shell,
            Err(error) if error.status() == Some(404) => return Ok(TaskOutput::Missing),
            Err(error) => return Err(error),
        };
        let shell = &shell["data"];
        let owned = match shell["metadata"]["sessionID"].as_str() {
            Some(owner) if owner == self.id => true,
            Some(owner) => {
                self.shared
                    .descends_from(&self.cli, owner, &self.id)
                    .await?
            }
            None => false,
        };
        if !owned {
            return Err(OpenCodeError::refused(
                "That shell does not belong to this session",
            ));
        }
        // Any read reports the output size; the daemon rejects an empty one.
        let probe = self
            .shared
            .get(&self.cli, &format!("{route}/output?{query}&limit=1"))
            .await?;
        let size = probe["data"]["size"].as_u64().unwrap_or(0);
        let start = size.saturating_sub(SHELL_BYTES);
        let output = self
            .shared
            .get(
                &self.cli,
                &format!("{route}/output?{query}&cursor={start}&limit={SHELL_BYTES}"),
            )
            .await?;
        let mut text = output["data"]["output"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if let Some(exit) = shell["exit"].as_i64()
            && shell["status"] != "running"
        {
            text.push_str(&format!("\n[exited with code {exit}]\n"));
        }
        Ok(TaskOutput::Text {
            text,
            truncated: start > 0,
        })
    }

    /// Subagent sessions are the background tasks here; stopping one
    /// interrupts that child session only.
    pub async fn stop_task(&self, task_id: &str) -> Result<(), OpenCodeError> {
        let child = lock(&self.shared.state)
            .parents
            .get(task_id)
            .is_some_and(|parent| parent.as_deref() == Some(&self.id));
        if !child {
            return Err(OpenCodeError::refused(
                "That subagent does not belong to this session",
            ));
        }
        let route = format!("/api/session/{}/interrupt", component(task_id));
        self.shared
            .api(&self.cli, Method::POST, &route, None)
            .await
            .map(drop)
    }

    // Running shells; older daemons without the route show none as running.
    // Owners are learned as soon as the listing lands, so later shell ends
    // route to their session.
    pub(super) async fn running_shells(&self) -> HashSet<String> {
        let route = format!("/api/shell?{}", location(&self.cli.cwd));
        let Ok(listing) = self.shared.get(&self.cli, &route).await else {
            return HashSet::new();
        };
        let mut state = lock(&self.shared.state);
        for shell in rows(&listing) {
            let (Some(id), Some(owner)) = (
                shell["id"].as_str(),
                shell["metadata"]["sessionID"].as_str(),
            ) else {
                continue;
            };
            state.shell_owners.insert(id, owner.to_owned());
            // A listed shell whose end arrived before its owner was known
            // left that owner's snapshot showing it running.
            if state.unowned_shell_ends.remove(id).is_some()
                && let Some(session) = state.sessions.get_mut(owner)
                && session.watch.is_some()
            {
                session.out.emit(OpenCodeEvent::Stale);
            }
        }
        rows(&listing)
            .iter()
            .filter_map(|shell| shell["id"].as_str().map(str::to_owned))
            .collect()
    }
}

// Each subagent tool in the window is a task; the daemon's active-session
// map says whether its session is still running. Background shells named by
// shell tools are tasks too.
pub(super) fn tasks(
    rows: &[Value],
    own: &str,
    active: &Value,
    running_shells: &HashSet<String>,
) -> Vec<OpenCodeTask> {
    let mut tasks: Vec<OpenCodeTask> = Vec::new();
    let mut parts: Vec<_> = tool_parts(rows).collect();
    parts.reverse();
    for (_, part) in parts {
        let state = &part["state"];
        let input = &state["input"];
        let label = |key: &str| input[key].as_str().map(str::to_owned);
        let shell = state["metadata"]["shellID"]
            .as_str()
            .filter(|shell| shell.starts_with("sh_"));
        let task = if let Some(shell) = shell
            && part["name"] == "shell"
            && input["background"] == true
        {
            OpenCodeTask {
                id: shell.to_owned(),
                label: label("command").unwrap_or_else(|| "Shell".into()),
                kind: "shell".into(),
                status: if running_shells.contains(shell) {
                    TaskStatus::Running
                } else {
                    TaskStatus::Completed
                },
                stoppable: false,
            }
        } else if let Some(child) = subagent_session(text(part, "name"), &state["metadata"], own) {
            let status =
                if active["data"][child]["type"] == "running" || state["status"] == "running" {
                    TaskStatus::Running
                } else if state["status"] == "error" {
                    TaskStatus::Failed
                } else {
                    TaskStatus::Completed
                };
            OpenCodeTask {
                id: child.to_owned(),
                label: label("description")
                    .or_else(|| label("prompt"))
                    .unwrap_or_else(|| "Subagent".into()),
                kind: label("agent")
                    .or_else(|| label("subagent_type"))
                    .unwrap_or_else(|| "subagent".into()),
                status,
                stoppable: status == TaskStatus::Running,
            }
        } else {
            continue;
        };
        match tasks.iter_mut().find(|held| held.id == task.id) {
            Some(held) => *held = task,
            None => tasks.push(task),
        }
    }
    tasks.split_off(tasks.len().saturating_sub(TASKS))
}
