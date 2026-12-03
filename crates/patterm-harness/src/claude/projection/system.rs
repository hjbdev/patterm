//! Notices for harness state: API retries, compaction, local command output
//! and Claude's notifications, and the workflow detail task frames carry.

use uuid::Uuid;

use super::workflow::WorkflowDetail;
use super::{ClaudeProjection, bound_text};
use crate::claude::{SystemEvent, SystemFrame, SystemKind};
use crate::projection::{Change, Message, MessageKind, NoticeLevel, Role};

impl ClaudeProjection {
    pub(super) fn system(&mut self, system: &SystemFrame) {
        let SystemEvent::Known(kind) = &system.event else {
            return;
        };
        match kind {
            SystemKind::TaskStarted(frame)
            | SystemKind::TaskProgress(frame)
            | SystemKind::TaskUpdated(frame)
            | SystemKind::TaskNotification(frame) => match self.workflows.task(kind, frame) {
                WorkflowDetail::Progress(detail) => {
                    self.workflow_details.insert(frame.task_id.clone(), detail);
                }
                WorkflowDetail::Native => {
                    self.workflow_details.remove(&frame.task_id);
                }
                WorkflowDetail::Unchanged => {}
            },
            // A retry run and a compaction each update one row in place, so
            // repeated attempts don't stack rows.
            SystemKind::ApiRetry {
                attempt,
                max_retries,
                retry_delay_ms,
                error_status,
                error,
            } => {
                let (id, attempts) = match self.retry.take() {
                    Some((id, attempts)) => (id, attempt.unwrap_or(attempts + 1)),
                    None => (self.next_notice("retry"), attempt.unwrap_or(1)),
                };
                let max = max_retries
                    .map(|max| format!(" of {max}"))
                    .unwrap_or_default();
                let delay = retry_delay_ms
                    .map(|delay| format!(" in {}s", js_round(delay, 1000).max(1)))
                    .unwrap_or_default();
                let reason = [
                    error_status.map(|status| status.to_string()),
                    error.as_ref().map(|error| error.replace('_', " ")),
                ]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
                let reason = if reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({reason})")
                };
                let text = format!(
                    "API request failed{reason}; retrying{delay} (attempt {attempts}{max})"
                );
                self.notice(id.clone(), NoticeLevel::Warning, text, false);
                self.retry = Some((id, attempts));
            }
            SystemKind::Status {
                status,
                compact_result,
                compact_error,
            } => {
                if status.as_deref() == Some("compacting") && self.compacting.is_none() {
                    let id = self.next_notice("compact");
                    self.notice(
                        id.clone(),
                        NoticeLevel::Info,
                        "Compacting the conversation…".into(),
                        false,
                    );
                    self.compacting = Some(id);
                } else if compact_result.as_deref() == Some("failed") {
                    let id = self
                        .compacting
                        .take()
                        .unwrap_or_else(|| self.next_notice("compact"));
                    let detail = compact_error
                        .as_ref()
                        .map(|error| format!(": {error}"))
                        .unwrap_or_default();
                    self.notice(
                        id,
                        NoticeLevel::Error,
                        format!("Compaction failed{detail}"),
                        true,
                    );
                }
            }
            SystemKind::CompactBoundary { compact_metadata } => {
                let metadata = compact_metadata.as_ref();
                let before = metadata
                    .and_then(|metadata| metadata.pre_tokens)
                    .map(|tokens| format!(" from {}k tokens", js_round(tokens, 1000)))
                    .unwrap_or_default();
                let after = metadata
                    .and_then(|metadata| metadata.post_tokens)
                    .map(|tokens| format!(" to {}k", js_round(tokens, 1000)))
                    .unwrap_or_default();
                let trigger =
                    if metadata.and_then(|metadata| metadata.trigger.as_deref()) == Some("auto") {
                        " automatically"
                    } else {
                        ""
                    };
                let id = self
                    .compacting
                    .take()
                    .unwrap_or_else(|| self.next_notice("compact"));
                self.notice(
                    id,
                    NoticeLevel::Info,
                    format!("Conversation compacted{trigger}{before}{after}"),
                    true,
                );
                // Subscribers re-read the snapshot for the new usage;
                // auto-compaction continues the turn, so no idle event follows.
                self.transcript.publish(Change::Pending);
            }
            // Output of local slash commands such as /cost or /context.
            SystemKind::LocalCommandOutput { content, uuid } if !content.trim().is_empty() => {
                let id = format!(
                    "command_{}",
                    uuid.clone().unwrap_or_else(|| Uuid::new_v4().to_string())
                );
                let row = Message::new(id, Role::Assistant, MessageKind::Text, bound_text(content));
                self.transcript.upsert(row, true, true);
            }
            SystemKind::Notification {
                text,
                priority,
                uuid,
            } if !text.trim().is_empty() => {
                let id = format!(
                    "notification_{}",
                    uuid.clone().unwrap_or_else(|| Uuid::new_v4().to_string())
                );
                let level = if matches!(priority.as_deref(), Some("high" | "immediate")) {
                    NoticeLevel::Warning
                } else {
                    NoticeLevel::Info
                };
                self.notice(id, level, text.clone(), true);
            }
            _ => {}
        }
    }
}

// JavaScript's Math.round(value / unit), which rounds halves up.
fn js_round(value: u64, unit: u64) -> u64 {
    (value + unit / 2) / unit
}
