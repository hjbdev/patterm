//! Claude's transcript: the rows, notices and pending views the client shows,
//! built from the driver's native frames as `ClaudeIntegratedHost.ts` and
//! `ClaudeStreamService.ts` build them.

mod goal;
mod rows;
mod system;
mod task_output;
mod task_workflow;
mod views;
mod workflow;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use serde_json::{Map, Value};
use uuid::Uuid;

use super::{ClaudeEvent, ClaudeSnapshot, Frame, Inbound};
use crate::projection::{
    Change, ImageStore, Limits, Message, MessageKind, NoticeLevel, Role, Snapshot, Transcript, iso,
};

pub(crate) use task_output::is_task_id;
pub use task_output::{ClaudeTaskLocation, read_task_output, task_root};
pub use workflow::{LiveWorkflow, LiveWorkflowAgent, LiveWorkflowPhase};

const TEXT_LIMIT: usize = 200_000;

/// Where Claude keeps a session's own files, for the goal checks its
/// stream leaves out.
#[derive(Debug, Clone)]
pub struct ClaudeSession {
    /// `CLAUDE_CONFIG_DIR`, or `~/.claude`.
    pub config_dir: PathBuf,
    pub cwd: PathBuf,
    pub session_id: String,
}

pub struct ClaudeProjection {
    transcript: Transcript,
    images: Option<ImageStore>,
    // Partial-message state per stream: the main agent's under "", each
    // subagent's under its Task tool call.
    streams: HashMap<String, Stream>,
    block_indices: BlockIndices,
    retry: Option<(String, u32)>,
    compacting: Option<String>,
    notices: u64,
    workflows: workflow::Workflows,
    // A workflow's progress detail comes from its phases and agents, until
    // Claude reports an error or a summary.
    workflow_details: HashMap<String, String>,
    goals: Option<goal::GoalReader>,
    // Salts the controls revision, so clients reread controls after a restart.
    salt: Uuid,
}

#[derive(Default)]
struct Stream {
    message_id: String,
    blocks: HashMap<u32, String>,
    tool_input: HashMap<u32, String>,
    // Final assistant frames arrive one per block in block order; stopped
    // indices queue here so each keeps its stream block's identity.
    stopped: VecDeque<u32>,
}

/// The next free block index per message, for frames without stream events.
/// Bounded: a message's blocks all arrive within its turn.
#[derive(Default)]
struct BlockIndices {
    next: HashMap<String, u32>,
    order: VecDeque<String>,
}

impl BlockIndices {
    const CAP: usize = 1000;

    fn take(&mut self, message_id: &str, streamed: Option<u32>) -> u32 {
        let next = self.next.get(message_id).copied().unwrap_or(0);
        let index = streamed.map_or(next, |streamed| streamed.max(next));
        if self.next.insert(message_id.to_owned(), index + 1).is_none() {
            self.order.push_back(message_id.to_owned());
            if self.order.len() > Self::CAP
                && let Some(oldest) = self.order.pop_front()
            {
                self.next.remove(&oldest);
            }
        }
        index
    }
}

impl ClaudeProjection {
    /// `images` stores the images rows show; `session` locates the goal
    /// checks Claude writes only to its own transcript.
    pub fn new(images: Option<PathBuf>, session: Option<ClaudeSession>) -> Self {
        Self {
            transcript: Transcript::new(Limits::default()),
            images: images.map(ImageStore::new),
            streams: HashMap::new(),
            block_indices: BlockIndices::default(),
            retry: None,
            compacting: None,
            notices: 0,
            workflows: workflow::Workflows::default(),
            workflow_details: HashMap::new(),
            goals: session.map(goal::GoalReader::new),
            salt: Uuid::new_v4(),
        }
    }

    pub fn transcript(&mut self) -> &mut Transcript {
        &mut self.transcript
    }

    /// The user's row for a prompt, before it goes to the driver. A retry
    /// of the same client uuid adds nothing. `attachments` are the client's
    /// display descriptors; uploads count the images and documents sent.
    pub fn prompt(
        &mut self,
        client_message_id: Uuid,
        text: &str,
        uploads: (usize, usize),
        attachments: &[Map<String, Value>],
    ) {
        let id = format!("user_{client_message_id}");
        if self.transcript.get(&id).is_some() {
            return;
        }
        let text = text.trim();
        let mut row = Message::new(
            id,
            Role::User,
            MessageKind::Text,
            if text.is_empty() {
                upload_label(uploads)
            } else {
                text.to_owned()
            },
        );
        row.client_message_id = Some(client_message_id.to_string());
        row.attachments = attachments.iter().take(40).filter_map(attachment).collect();
        self.transcript.upsert(row, true, true);
    }

    /// Applies one driver event; afterwards the host sends
    /// `transcript().take_events()`.
    pub fn apply(&mut self, event: &ClaudeEvent, driver: &ClaudeSnapshot) {
        match event {
            ClaudeEvent::Native(frame) => self.native(frame),
            // Diagnostics on stderr are harness warnings, not something the
            // model said.
            ClaudeEvent::Stderr(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    self.notice(
                        format!("stderr_{}", Uuid::new_v4()),
                        NoticeLevel::Warning,
                        bound_text(text),
                        true,
                    );
                }
            }
            ClaudeEvent::Exited { detail, .. } => {
                self.streams.clear();
                if let Some(detail) = detail {
                    self.notice(
                        format!("error_{}", Uuid::new_v4()),
                        NoticeLevel::Error,
                        detail.clone(),
                        true,
                    );
                }
            }
            ClaudeEvent::Status(status) => self.transcript.publish(Change::Status {
                status: views::delivery_status(*status),
                detail: None,
            }),
            ClaudeEvent::TurnEnded {
                interrupted, error, ..
            } => self.turn_ended(*interrupted, error.as_deref()),
            ClaudeEvent::TurnBoundary => self.transcript.publish(Change::TurnBoundary),
            ClaudeEvent::Tasks => self.transcript.publish(Change::Tasks {
                background_tasks: Some(running_tasks(driver)),
            }),
            ClaudeEvent::Opened(_)
            | ClaudeEvent::Closed { .. }
            | ClaudeEvent::Controls
            | ClaudeEvent::Usage => {
                self.transcript.publish(Change::Pending);
            }
        }
    }

    /// Flushes streamed text, then everything a subscriber needs as of the
    /// revision it reports.
    pub fn snapshot(&mut self, driver: &ClaudeSnapshot) -> Snapshot {
        self.transcript.flush_appends();
        let (goal, markers) = self
            .goals
            .as_mut()
            .map(goal::GoalReader::read)
            .unwrap_or_default();
        let messages = crate::goals::place_markers(self.transcript.messages(), &markers);
        let (permissions, questions, forms) = views::pending(&driver.pending);
        Snapshot {
            revision: self.transcript.revision(),
            status: views::delivery_status(driver.status),
            status_detail: driver.status_detail.clone(),
            messages,
            history_cursor: None,
            permissions,
            questions,
            forms,
            usage: views::usage(&driver.usage),
            tasks: views::tasks(&driver.tasks, &self.workflow_details),
            queue: Vec::new(),
            goal,
            controls: views::controls(&driver.controls, self.salt, driver.remote),
            last_turn_boundary_at: driver.last_turn_boundary_at.map(iso),
            mcp_failures: Vec::new(),
            history_unavailable: None,
            auto_managed: None,
            auto_reviewing: None,
            auto_approved: Vec::new(),
        }
    }

    /// The form a pending elicitation shows, to shape its answer to the
    /// schema's own types.
    pub fn form(
        driver: &ClaudeSnapshot,
        request_id: &str,
    ) -> Option<crate::elicitation::ElicitationForm> {
        driver.pending.iter().find_map(|pending| match pending {
            crate::claude::ClaudePending::Form {
                request_id: id,
                request,
            } if id == request_id => Some(views::form(id, request)),
            _ => None,
        })
    }

    /// What the agent is doing, as clients show it.
    pub fn status(driver: &ClaudeSnapshot) -> crate::projection::DeliveryStatus {
        views::delivery_status(driver.status)
    }

    /// The composer's selectors and commands, as the snapshot has them.
    pub fn controls(&self, driver: &ClaudeSnapshot) -> crate::projection::Controls {
        views::controls(&driver.controls, self.salt, driver.remote)
    }

    /// The live state of a workflow task, by task id or by run id, for the
    /// task drawer.
    pub fn workflow(&self, task_id: &str, run_id: Option<&str>) -> Option<&LiveWorkflow> {
        self.workflows.find(task_id, run_id)
    }

    fn native(&mut self, frame: &Inbound) {
        let Inbound::Known(frame) = frame else {
            return;
        };
        match frame {
            Frame::Assistant(assistant) => {
                let parent = parent(assistant.parent_tool_use_id.as_deref());
                self.assistant(&assistant.message, parent);
                // /goal answers locally; the goal it set or cleared is in the
                // session transcript, which only a snapshot reads.
                if assistant
                    .local_command_run
                    .as_ref()
                    .is_some_and(|run| run.command.as_deref() == Some("goal"))
                {
                    self.transcript.publish(Change::Pending);
                }
            }
            Frame::User(user) => {
                self.tool_results(user);
                self.subagent_prompt(user);
            }
            Frame::StreamEvent(stream) => {
                self.stream_event(&stream.event, parent(stream.parent_tool_use_id.as_deref()));
            }
            Frame::System(system) => self.system(system),
            Frame::Result(result) => self.settle_retry(!result.is_error),
            _ => {}
        }
    }

    fn turn_ended(&mut self, interrupted: bool, error: Option<&str>) {
        self.streams.remove("");
        // A finished turn has no tools in flight. Background subagents keep
        // working after the main turn, so theirs stay unless it was stopped.
        self.settle_running_tools(
            if interrupted {
                "Interrupted"
            } else {
                "Turn ended before the tool finished"
            },
            !interrupted,
        );
        if let Some(error) = error {
            self.notice(
                format!("result_{}", Uuid::new_v4()),
                NoticeLevel::Error,
                error.to_owned(),
                true,
            );
        }
    }

    // A retry run that ends in a finished turn says it recovered.
    fn settle_retry(&mut self, recovered: bool) {
        if let Some((id, attempts)) = self.retry.take()
            && recovered
        {
            let text = format!(
                "Recovered after {attempts} {}",
                if attempts == 1 { "retry" } else { "retries" }
            );
            self.notice(id, NoticeLevel::Info, text, true);
        }
    }

    fn notice(&mut self, id: String, level: NoticeLevel, text: String, complete: bool) {
        self.transcript
            .upsert(Message::notice(id, level, text), true, complete);
    }

    fn next_notice(&mut self, kind: &str) -> String {
        self.notices += 1;
        format!("{kind}_{}", self.notices)
    }
}

fn parent(id: Option<&str>) -> Option<&str> {
    id.filter(|id| !id.is_empty())
}

// Running work, so idle hibernation sees it without a snapshot.
fn running_tasks(driver: &ClaudeSnapshot) -> u32 {
    let running = driver
        .tasks
        .iter()
        .filter(|task| matches!(task.status.as_str(), "running" | "pending"))
        .count();
    u32::try_from(running.max(driver.background_agents)).unwrap_or(u32::MAX)
}

/// Text past the limit is cut, so one tool's output cannot flood the
/// channel. The limit counts UTF-16 units, as JavaScript did.
fn bound_text(value: &str) -> String {
    let mut units = 0;
    for (index, character) in value.char_indices() {
        units += character.len_utf16();
        if units > TEXT_LIMIT {
            return format!("{}\n… output truncated", &value[..index]);
        }
    }
    value.to_owned()
}

fn upload_label((images, documents): (usize, usize)) -> String {
    let count = |n: usize, noun: &str| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
    [(images, "image"), (documents, "file")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, noun)| count(n, noun))
        .collect::<Vec<_>>()
        .join(", ")
}

// The client's display descriptor for an attachment: never a server path or
// base64; a stored image is shown by its hash.
fn attachment(item: &Map<String, Value>) -> Option<Map<String, Value>> {
    let text = |key: &str, limit: usize| {
        item.get(key)
            .and_then(Value::as_str)
            .map(|text| Value::String(text.chars().take(limit).collect()))
    };
    let name =
        text("name", 500).filter(|name| name.as_str().is_some_and(|name| !name.is_empty()))?;
    let mut out = Map::new();
    out.insert("name".into(), name);
    for (key, value) in [
        (
            "type",
            item.get("type").filter(|value| value.is_string()).cloned(),
        ),
        (
            "mime",
            item.get("mime").filter(|value| value.is_string()).cloned(),
        ),
        ("detail", text("detail", 1000)),
        (
            "sha256",
            item.get("sha256")
                .filter(|hash| {
                    hash.as_str().is_some_and(|hash| {
                        hash.len() == 64
                            && hash
                                .bytes()
                                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                    })
                })
                .cloned(),
        ),
    ] {
        if let Some(value) = value {
            out.insert(key.into(), value);
        }
    }
    Some(out)
}
