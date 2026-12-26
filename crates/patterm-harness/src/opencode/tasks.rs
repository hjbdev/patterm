//! Background work a session started: subagent sessions and shells.

use std::collections::{HashMap, HashSet};

use hyper::Method;
use serde_json::Value;

use super::snapshot::tool_parts_indexed;
use super::transport::{component, location};
use super::{OpenCodeError, OpenCodeEvent, OpenCodeSession, rows, subagent_session, text};
use crate::lock;

// Retain only the newest completed background shells. Native children
// carry transcript anchors and have their own bounded discovery window.
const FINISHED_SHELLS: usize = 20;
// Task drawer page size, and how much of a shell's output it shows.
const TASK_PAGE: usize = 100;
const SHELL_BYTES: u64 = 256 * 1024;
// Labels are metadata, not prompts: keep them short and on one line.
const LABEL_CHARS: usize = 120;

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
    /// Whether this is a real native agent session, not a shell or job.
    pub native: bool,
    /// Immediate native parent session when this is a deeper child; `None`
    /// for a direct child of the attached session.
    pub parent_native_id: Option<String>,
    /// Parent transcript tool-row ids that spawned or continued this child.
    pub tool_ids: Vec<String>,
    /// Whether the child's own transcript is readable through task output.
    pub readable: bool,
}

/// A child session listed by the daemon, reconciled with the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ListedAgent {
    pub id: String,
    /// `None` for a direct child of the attached session.
    pub parent_id: Option<String>,
    pub title: Option<String>,
    pub agent: Option<String>,
    pub outcome: Option<String>,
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
        let shell = match self.native_get(&format!("{route}?{query}")).await {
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
            .native_get(&format!("{route}/output?{query}&limit=1"))
            .await?;
        let size = probe["data"]["size"].as_u64().unwrap_or(0);
        let start = size.saturating_sub(SHELL_BYTES);
        let output = self
            .native_get(&format!(
                "{route}/output?{query}&cursor={start}&limit={SHELL_BYTES}"
            ))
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
        let cached = lock(&self.shared.state).parents.get(task_id).cloned();
        let child = match cached {
            Some(Some(parent)) => parent == self.id,
            Some(None) => false,
            None => {
                let route = format!("/api/session/{}", component(task_id));
                let info = self.native_get(&route).await?;
                let parent = text(&info["data"], "parentID").map(str::to_owned);
                let direct = parent.as_deref() == Some(self.id.as_str());
                lock(&self.shared.state).parents.insert(task_id, parent);
                direct
            }
        };
        if !child {
            return Err(OpenCodeError::refused(
                "That subagent does not belong to this session",
            ));
        }
        let route = format!("/api/session/{}/interrupt", component(task_id));
        self.native_api(Method::POST, &route, None).await.map(drop)
    }

    // Running shells; older daemons without the route show none as running.
    // Owners are learned as soon as the listing lands, so later shell ends
    // route to their session.
    pub(super) async fn running_shells(&self) -> HashSet<String> {
        let route = format!("/api/shell?{}", location(&self.cli.cwd));
        let Ok(listing) = self.native_get(&route).await else {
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
            // A listed background shell whose end arrived before its owner was
            // known left that owner's snapshot showing it running.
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

fn clean_label(value: Option<&str>) -> Option<String> {
    let collapsed = value?.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut label: String = collapsed.chars().take(LABEL_CHARS).collect();
    if collapsed.chars().count() > LABEL_CHARS {
        label.push('…');
    }
    Some(label)
}

fn session_target(id: &str) -> bool {
    id.starts_with("ses") && id.len() > 3
}

fn tool_status(state: &Value, active: &Value, child: &str) -> TaskStatus {
    if active["data"][child]["type"] == "running" || state["status"] == "running" {
        TaskStatus::Running
    } else if state["status"] == "error" {
        TaskStatus::Failed
    } else {
        TaskStatus::Completed
    }
}

fn listed_status(listed: &ListedAgent, active: &Value) -> TaskStatus {
    if active["data"][listed.id.as_str()]["type"] == "running" {
        TaskStatus::Running
    } else if listed.outcome.as_deref() == Some("failed") {
        TaskStatus::Failed
    } else {
        TaskStatus::Completed
    }
}

fn push_task(tasks: &mut Vec<OpenCodeTask>, next: OpenCodeTask) {
    let Some(held) = tasks.iter_mut().find(|task| task.id == next.id) else {
        tasks.push(next);
        return;
    };
    // A real tool label wins over a fallback or the session title.
    if (held.label.is_empty() || held.label == "Subagent")
        && !next.label.is_empty()
        && next.label != "Subagent"
    {
        held.label = next.label;
    }
    if (held.kind.is_empty() || held.kind == "subagent")
        && !next.kind.is_empty()
        && next.kind != "subagent"
    {
        held.kind = next.kind;
    }
    // Delegations arrive oldest first. A successful continuation clears
    // an earlier failure. The later directory listing is a fallback and
    // may lack an outcome, but live activity always takes precedence.
    if !next.tool_ids.is_empty() || next.status == TaskStatus::Running {
        held.status = next.status;
    }
    held.native |= next.native;
    held.readable |= next.readable;
    // Direct evidence from the attached transcript beats a deeper listing.
    if next.parent_native_id.is_none() {
        held.parent_native_id = None;
    }
    for tool_id in next.tool_ids {
        if !held.tool_ids.contains(&tool_id) {
            held.tool_ids.push(tool_id);
        }
    }
}

fn scan_tool_rows<'a>(
    parent_session: &str,
    rows: impl Iterator<Item = &'a Value>,
    active: &Value,
    known: &HashMap<String, String>,
    nested_parent: Option<&str>,
    running_shells: Option<&HashSet<String>>,
) -> Vec<OpenCodeTask> {
    let mut found = Vec::new();
    for (message, index, part) in tool_parts_indexed(rows) {
        let state = &part["state"];
        let input = &state["input"];
        if let Some(running_shells) = running_shells {
            let shell = state["metadata"]["shellID"]
                .as_str()
                .filter(|shell| shell.starts_with("sh_"));
            if let Some(shell) = shell
                && part["name"] == "shell"
                && input["background"] == true
            {
                found.push(OpenCodeTask {
                    id: shell.to_owned(),
                    label: input["command"].as_str().unwrap_or("Shell").to_owned(),
                    kind: "shell".into(),
                    status: if running_shells.contains(shell) {
                        TaskStatus::Running
                    } else {
                        TaskStatus::Completed
                    },
                    stoppable: false,
                    native: false,
                    parent_native_id: None,
                    tool_ids: Vec::new(),
                    readable: false,
                });
                continue;
            }
        }
        let named = subagent_session(text(part, "name"), &state["metadata"], parent_session);
        let child = named
            .map(str::to_owned)
            .or_else(|| text(part, "id").and_then(|tool| known.get(tool).cloned()))
            .filter(|child| child != parent_session);
        let Some(child) = child else {
            continue;
        };
        let row_id = text(message, "id").map(|id| format!("{id}-{index}"));
        let label = clean_label(input["description"].as_str());
        let kind = clean_label(
            input["agent"]
                .as_str()
                .or_else(|| input["subagent_type"].as_str()),
        );
        let readable = session_target(&child);
        found.push(OpenCodeTask {
            id: child.clone(),
            label: label.unwrap_or_default(),
            kind: kind.unwrap_or_default(),
            status: tool_status(state, active, &child),
            stoppable: false,
            native: true,
            parent_native_id: nested_parent.map(str::to_owned),
            tool_ids: row_id.into_iter().collect(),
            readable,
        });
    }
    found
}

/// Tasks from the attached transcript, listed descendants and fetched child
/// transcripts. Shells carry no native agent; native children carry verified
/// lineage, spawn row ids and safe read/stop capabilities.
pub(super) fn tasks(
    rows: &[Value],
    own: &str,
    active: &Value,
    running_shells: &HashSet<String>,
    listed: &[ListedAgent],
    known: &HashMap<String, String>,
    child_rows: &[(&str, &[Value])],
) -> Vec<OpenCodeTask> {
    // The attached window arrives newest first; child transcripts are oldest
    // first. Scan both oldest first so spawn rows accumulate in order.
    let mut tasks = Vec::new();
    for task in scan_tool_rows(
        own,
        rows.iter().rev(),
        active,
        known,
        None,
        Some(running_shells),
    ) {
        push_task(&mut tasks, task);
    }
    for &(parent, child) in child_rows {
        let empty = HashMap::new();
        for task in scan_tool_rows(parent, child.iter(), active, &empty, Some(parent), None) {
            push_task(&mut tasks, task);
        }
    }
    for listed in listed {
        let label = clean_label(listed.title.as_deref())
            .or_else(|| clean_label(listed.agent.as_deref()))
            .unwrap_or_else(|| "Subagent".into());
        let kind = clean_label(listed.agent.as_deref()).unwrap_or_else(|| "subagent".into());
        let task = OpenCodeTask {
            id: listed.id.clone(),
            label,
            kind,
            status: listed_status(listed, active),
            stoppable: false,
            native: true,
            parent_native_id: listed.parent_id.clone(),
            tool_ids: Vec::new(),
            readable: session_target(&listed.id),
        };
        push_task(&mut tasks, task);
    }
    for task in &mut tasks {
        if task.label.is_empty() {
            task.label = if task.native {
                "Subagent".into()
            } else {
                "Background task".into()
            };
        }
        if task.kind.is_empty() {
            task.kind = if task.native {
                "subagent".into()
            } else {
                "shell".into()
            };
        }
        task.stoppable = task.native
            && task.readable
            && task.status == TaskStatus::Running
            && task.parent_native_id.is_none();
    }
    let finished_shell = |task: &OpenCodeTask| !task.native && task.status != TaskStatus::Running;
    let mut excess = tasks
        .iter()
        .filter(|task| finished_shell(task))
        .count()
        .saturating_sub(FINISHED_SHELLS);
    tasks.retain(|task| {
        if excess > 0 && finished_shell(task) {
            excess -= 1;
            return false;
        }
        true
    });
    tasks
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn continuation_supersedes_failure_and_listing_preserves_anchors() {
        let row = |id: &str, status: &str| {
            json!({
                "type":"assistant", "id":id, "content":[{"type":"tool", "name":"task",
                "state":{"status":status,"metadata":{"sessionID":"ses_child"}}}]
            })
        };
        let listed = (0..60)
            .map(|i| ListedAgent {
                id: format!("ses_{i}"),
                parent_id: None,
                agent: None,
                title: None,
                outcome: None,
            })
            .collect::<Vec<_>>();
        let rows = [row("new", "completed"), row("old", "error")];
        let result = tasks(
            &rows,
            "ses_parent",
            &Value::Null,
            &HashSet::new(),
            &listed,
            &HashMap::new(),
            &[],
        );
        assert_eq!(result.len(), 61);
        assert_eq!(result[0].tool_ids, ["old-0", "new-0"]);
        assert_eq!(result[0].status, TaskStatus::Completed);
    }

    #[test]
    fn shell_limit_preserves_running_shells_and_busy_children() {
        let rows = (0..=FINISHED_SHELLS + 1)
            .rev()
            .map(|i| {
                json!({
                    "type":"assistant", "content":[{"type":"tool", "name":"shell",
                    "state":{"input":{"background":true},"metadata":{"shellID":format!("sh_{i}")}}}]
                })
            })
            .collect::<Vec<_>>();
        let child = ListedAgent {
            id: "ses_live".into(),
            parent_id: None,
            agent: None,
            title: None,
            outcome: None,
        };
        let result = tasks(
            &rows,
            "ses_parent",
            &json!({"data":{"ses_live":{"type":"running"}}}),
            &HashSet::from(["sh_0".into()]),
            &[child],
            &HashMap::new(),
            &[],
        );
        assert_eq!(result.len(), FINISHED_SHELLS + 2);
        assert_eq!(result[0].id, "sh_0");
        assert_eq!(result[1].id, "sh_2");
        assert!(result.last().unwrap().stoppable);
    }
}
