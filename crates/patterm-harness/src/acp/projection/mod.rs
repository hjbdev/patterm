//! Antigravity's transcript: the rows, notices and pending views the client
//! shows, built from the ACP driver's events as `AcpIntegratedHost.ts`,
//! `AntigravitySubagents.ts` and `AcpProviderService.ts` build them.
//!
//! Main rows keep their own budget of 1000 and subagent rows, nested under
//! their `invoke_subagent` tool row, one of 400. A snapshot carries the
//! newest page of main rows with the subagent rows under them; older pages
//! are read with [`AcpProjection::older`].

mod activity;
mod diff;
mod paging;
mod rows;
mod subagents;
mod task_output;
mod task_workflow;
mod views;

pub use task_output::{AcpTaskQuery, WorkflowMeta, read_task_output};

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use serde_json::{Map, Value};
use uuid::Uuid;

use super::{AcpEvent, AcpNotice, AcpSnapshot, AcpStatus, AcpUpdate};
use crate::projection::{
    Change, ImageStore, Limits, Message, MessageKind, OlderPage, Role, Snapshot, Transcript, iso,
};

const MAX_MESSAGES: usize = 1000;
const MAX_SUBAGENT_MESSAGES: usize = 400;
const MAX_TRACKED_IDS: usize = 1000;

/// A prompt waiting for agy to confirm it.
struct Echo {
    client_message_id: String,
    attachments: Vec<Map<String, Value>>,
    created_at: String,
    // The row the prompt answers after: a late receipt puts the prompt
    // before the reply that already streamed.
    anchor: Option<String>,
}

pub struct AcpProjection {
    transcript: Transcript,
    images: Option<ImageStore>,
    mcp_servers: Vec<String>,
    // The row a chunk without a native message id continues.
    block: Option<String>,
    // Rows by native message, so a message's chunks share one row.
    native_blocks: HashMap<(Role, MessageKind, String), String>,
    native_order: VecDeque<(Role, MessageKind, String)>,
    echoes: HashMap<String, Echo>,
    // Main rows trimmed from the front, so cursors keep naming the same row.
    dropped: usize,
    // A prompt confirmed after its reply was spliced in before it; the live
    // window reaches back to it.
    floor: Option<String>,
    host_id: Uuid,
    controls_revision: u64,
}

impl AcpProjection {
    /// `images` stores the images rows show; `mcp_servers` are the names of
    /// the MCP servers the launch passed, which name agy's MCP tools.
    pub fn new(images: Option<PathBuf>, mcp_servers: Vec<String>) -> Self {
        Self {
            transcript: Transcript::new(Limits {
                main: MAX_MESSAGES,
                nested: MAX_SUBAGENT_MESSAGES,
            }),
            images: images.map(ImageStore::new),
            mcp_servers,
            block: None,
            native_blocks: HashMap::new(),
            native_order: VecDeque::new(),
            echoes: HashMap::new(),
            dropped: 0,
            floor: None,
            host_id: Uuid::new_v4(),
            controls_revision: 0,
        }
    }

    pub fn transcript(&mut self) -> &mut Transcript {
        &mut self.transcript
    }

    /// The display attachments of a prompt about to go to the driver. Its
    /// row appears once agy confirms it.
    pub fn prompt(&mut self, client_message_id: &str, attachments: &[Map<String, Value>]) {
        self.echoes.insert(
            client_message_id.to_owned(),
            Echo {
                client_message_id: client_message_id.to_owned(),
                attachments: attachments.to_vec(),
                created_at: crate::projection::now_iso(),
                anchor: None,
            },
        );
    }

    /// Applies one driver event; afterwards the host sends
    /// `transcript().take_events()`.
    pub fn apply(&mut self, event: &AcpEvent, driver: &AcpSnapshot) {
        match event {
            AcpEvent::Native(AcpUpdate::Typed(notification)) => {
                self.update(&notification.update);
            }
            AcpEvent::Native(AcpUpdate::Unknown(_)) => {}
            AcpEvent::Status(status) => {
                // A turn that ended or failed leaves no run of text open.
                if !matches!(status, AcpStatus::Working(_)) {
                    self.block = None;
                }
                let (status, detail) = views::status(status);
                self.transcript.publish(Change::Status { status, detail });
            }
            AcpEvent::PromptSent { client_message_id } => {
                self.block = None;
                self.floor = None;
                let anchor = self.main_rows().last().map(|row| row.id.clone());
                let echo = self
                    .echoes
                    .entry(client_message_id.clone())
                    .or_insert_with(|| Echo {
                        client_message_id: client_message_id.clone(),
                        attachments: Vec::new(),
                        created_at: crate::projection::now_iso(),
                        anchor: None,
                    });
                echo.anchor = anchor;
            }
            AcpEvent::PromptAdmitted {
                client_message_id,
                text,
            } => self.admit(client_message_id, text),
            AcpEvent::ToolsEnded {
                tool_call_ids,
                reason,
            } => self.tools_ended(tool_call_ids, reason),
            AcpEvent::Notice(notice) => self.notice(notice),
            AcpEvent::Opened(_) => {
                self.block = None;
                self.transcript.publish(Change::Pending);
            }
            AcpEvent::Closed { .. } | AcpEvent::Usage => self.transcript.publish(Change::Pending),
            AcpEvent::Controls => {
                self.controls_revision += 1;
                self.transcript.publish(Change::Pending);
            }
            AcpEvent::TurnBoundary => self.transcript.publish(Change::TurnBoundary),
            AcpEvent::Tasks => self.transcript.publish(Change::Tasks {
                background_tasks: Some(views::running_tasks(&driver.tasks)),
            }),
            AcpEvent::Subagent(event) => self.subagent(event),
            AcpEvent::Exited => {}
        }
    }

    /// Flushes streamed text, then the newest page as of the revision it
    /// reports.
    pub fn snapshot(&mut self, driver: &AcpSnapshot) -> Snapshot {
        self.transcript.flush_appends();
        let (messages, history_cursor) = self.live_window();
        let (permissions, forms) = views::pending(&driver.pending);
        let (status, status_detail) = views::status(&driver.status);
        Snapshot {
            revision: self.transcript.revision(),
            status,
            status_detail,
            messages,
            history_cursor,
            permissions,
            questions: Vec::new(),
            forms,
            usage: views::usage(&driver.usage),
            tasks: views::tasks(&driver.tasks),
            queue: Vec::new(),
            goal: None,
            controls: views::controls(&driver.controls, self.controls_revision),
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
        driver: &AcpSnapshot,
        request_id: &str,
    ) -> Option<crate::elicitation::ElicitationForm> {
        driver.pending.iter().find_map(|pending| match pending {
            crate::acp::AcpPending::Form {
                request_id: id,
                request,
                pair_other_fields,
            } if id == request_id => Some(views::form(id, request, *pair_other_fields)),
            _ => None,
        })
    }

    /// What the agent is doing, as clients show it.
    pub fn status(driver: &AcpSnapshot) -> crate::projection::DeliveryStatus {
        views::status(&driver.status).0
    }

    /// The page before `cursor`, or an error when the cursor is from an
    /// earlier host or names rows no longer kept.
    pub fn older(&self, cursor: &str) -> Result<OlderPage, StaleCursor> {
        self.older_page(cursor)
    }

    fn main_rows(&self) -> impl DoubleEndedIterator<Item = &Message> {
        self.transcript
            .messages()
            .iter()
            .filter(|row| row.parent_id.is_none())
    }

    // Adds or replaces a main row, counting rows the budget drops.
    fn replace(&mut self, message: Message, complete: bool) {
        let before = self.main_rows().count();
        let new = self.transcript.get(&message.id).is_none();
        self.transcript.upsert(message, true, complete);
        if new {
            self.dropped += (before + 1).saturating_sub(self.main_rows().count());
        }
    }

    fn notice(&mut self, notice: &AcpNotice) {
        let (id, level, text) = views::notice(notice);
        let id = id.map_or_else(|| Uuid::new_v4().to_string(), str::to_owned);
        self.replace(Message::notice(id, level, text), false);
    }

    fn remember_block(&mut self, key: (Role, MessageKind, String), row: String) {
        if self.native_blocks.insert(key.clone(), row).is_none() {
            self.native_order.push_back(key);
            if self.native_order.len() > MAX_TRACKED_IDS
                && let Some(oldest) = self.native_order.pop_front()
            {
                self.native_blocks.remove(&oldest);
            }
        }
    }
}

/// A history cursor from an earlier host, or for rows since dropped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("This history cursor is no longer valid; reopen the conversation")]
pub struct StaleCursor;
