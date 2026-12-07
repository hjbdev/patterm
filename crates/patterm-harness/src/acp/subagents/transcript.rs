use std::sync::LazyLock;
use std::time::{Duration, UNIX_EPOCH};

use regex::Regex;
use serde_json::{Map, Value};

use super::{
    Invoke, PendingTool, SubagentDetail, SubagentEvent, SubagentStep, TaskStatus, Tracker,
    first_line, invoke_kind, invoke_label, nonempty_or, regex, subagent_id_of, swarm_member_of,
    text_field, workflow_step,
};
use crate::acp::receipt::parse_timestamp;

const MAX_CHUNKS_PER_POLL: usize = 16;
// A child whose transcript ended on a tool-free reply and has gone quiet
// this long is done: agy sends no separate completion message.
const SETTLED_IDLE: Duration = Duration::from_secs(5);

impl Tracker {
    pub(super) fn poll_parent(&mut self) {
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

    pub(super) fn poll_subagent(&mut self, index: usize) {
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
