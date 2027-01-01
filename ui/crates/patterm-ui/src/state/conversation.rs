//! Conversation subscription, interactive reply cards, optimistic sends, streaming events,
//! and tool formatting.

use std::collections::{HashMap, HashSet};

use patterm_protocol::agents::{
    AgentConversation, AgentSent, ConversationEvents, DeliveryOutcome, FormChoice,
    PermissionChoice, QueueAction,
};
use patterm_protocol::conversation::{
    Change, ControlOption, ControlSelector, Controls, DeliveryStatus, FormConditionOp, FormField,
    FormFieldType, FormOption, FormRequest, Goal, GoalStatus, Message, MessageKind, NativeCommand,
    Permission, Question, QuestionOption, QuestionRequest, QueueDelivery, QueuedMessage, Role,
    Snapshot, Task, TaskStatus, Usage, UsageLimit,
};
use patterm_protocol::notifications::CloseRequestDecision;
use patterm_protocol::sandboxes::{SandboxState, SandboxWorkspace, SessionPlacement};
use rune::{FileDialogError, FileHandle, Key, KeyEvent, TextEdit, Tx};
use rune_kit::list_nav::{NavAction, NavPolicy};
use rune_kit::{ComboboxState, SelectState};
use serde_json::{Map, Value};

use super::history_source::{
    HISTORY_SEARCH_DEBOUNCE_SECS, HistoryList, HistoryRead, HistorySource, history_host_of,
};
use super::types::{ChatRow, ConnState, SessionEntry};
use super::{AppState, url_encode_component, uuid};
use crate::attach::AttachSource;
use crate::net::{NetClient, NetCommand};

#[derive(Default)]
pub(super) struct SessionDraft {
    editor: TextEdit,
    outgoing: Vec<ChatRow>,
    ui: ConversationUiState,
}

pub(super) struct TranscriptPreview {
    pub(super) session: String,
    pub(super) process: String,
    pub(super) rows: Vec<ChatRow>,
}

/// Rows as a thread first draws them, the last one streaming while its agent works.
pub(super) fn window_rows(messages: &[Message], working: bool) -> Vec<ChatRow> {
    messages
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, m)| chat_row_from_message(m, working && i + 1 == messages.len()))
        .collect()
}

/// Top-level rows a saved tail keeps: enough to fill a screen of collapsed tool calls.
const TAIL_ROWS: usize = 60;

/// The end of a thread, bounded so leaving one never holds on to its large tool output.
pub(super) fn saved_tail(mut rows: Vec<ChatRow>) -> Vec<ChatRow> {
    let mut budget = 256 * 1024usize;
    let mut kept = 0;
    let mut start = rows.len();
    for (i, row) in rows.iter().enumerate().rev() {
        let bytes = row.text.len()
            + row.notify_message.len()
            + [
                &row.tool_command,
                &row.tool_patch,
                &row.tool_args_json,
                &row.tool_plan,
                &row.tool_error,
                &row.title,
            ]
            .iter()
            .filter_map(|s| s.as_ref())
            .map(String::len)
            .sum::<usize>()
            + row.tool_view.iter().flatten().map(|section| section.bytes()).sum::<usize>();
        let Some(left) = budget.checked_sub(bytes) else {
            break;
        };
        budget = left;
        start = i;
        kept += usize::from(row.parent_id.is_none());
        if kept == TAIL_ROWS {
            break;
        }
    }
    // Half a tool group would be counted and keyed differently from the live one, so a cut
    // tail starts at a message where it can.
    if start > 0
        && let Some(message) = rows[start..]
            .iter()
            .position(|r| r.parent_id.is_none() && r.kind == MessageKind::Text)
    {
        start += message;
    }
    rows.drain(..start);
    // Subagent rows draw inside the call that started them, so they stay only with it.
    let mut ids = HashSet::new();
    rows.retain(|r| {
        let keep = r.parent_id.as_ref().is_none_or(|parent| ids.contains(parent));
        if keep {
            ids.insert(r.id.clone());
        }
        keep
    });
    rows
}

impl AppState {
    // Reuse only the displayed tail, never permissions, controls, draft input or
    // pending sends. A preview has no revision and cannot affect reconciliation.
    fn remember_transcript(&mut self) {
        let Some(session) = self.selected_session_id.as_ref() else {
            return;
        };
        let Some(process) = self.conversation.snapshot_owner.take() else {
            return;
        };
        self.warm.visited(session);
        self.previews.retain(|p| p.session != *session);
        if (self.conn != ConnState::Live && !self.reconnecting())
            || !self.conversation.optimistic.is_empty()
            || self.conversation_error.is_some()
            || self.messages.is_empty()
        {
            return;
        }
        // A tail is display-only but still reads as transcript: never carry a
        // prompt the agent accepted or held before the server echoed it.
        let server = self.conversation.server_rows();
        self.messages.retain(|r| server.contains(r.id.as_str()));
        let mut rows = std::mem::take(&mut self.conversation.older.rows);
        rows.append(&mut self.messages);
        let rows = saved_tail(rows);
        if rows.is_empty() {
            return;
        }
        if self.previews.len() >= 4 {
            self.previews.remove(0);
        }
        self.previews.push(TranscriptPreview {
            session: session.clone(),
            process,
            rows,
        });
    }

    pub(crate) fn transcript_rows(&self) -> &[ChatRow] {
        if ((self.conn == ConnState::Live && self.conversation_loading) || self.reconnecting())
            && self.conversation.snapshot.is_none()
            && self.messages.is_empty()
            && let Some(s) = self.active_session()
            && !session_ended(&s.status)
            && let Some(preview) =
                self.previews.iter().find(|p| p.session == s.id && p.process == s.process_id)
        {
            return &preview.rows;
        }
        &self.messages
    }

    pub(super) fn switch_session(&mut self, next: Option<String>) {
        if self.selected_session_id == next {
            self.ensure_mention_host_data();
            return;
        }
        self.invalidate_attachment_picker();
        self.figures.reset();
        let resume_next_token = self.conversation.resume_next_token;
        // Leaving a thread keeps what streamed since the last checkpoint.
        #[cfg(target_os = "android")]
        self.checkpoint();
        self.close_media_viewer();
        self.remember_transcript();
        self.unsubscribe_agent();
        if let Some(id) = self.selected_session_id.take() {
            self.composer.finish_composition();
            let ui = &mut self.conversation;
            if !self.composer.text.is_empty()
                || !ui.attachments.is_empty()
                || !ui.optimistic.is_empty()
                || !ui.pending_interactions.is_empty()
                || ui.command.is_some()
                || ui.uncertain.is_some()
                || !ui.queue_then.is_empty()
                || ui.goal_mode
            {
                // Don't retain the transcript, control snapshot or interaction cards.
                let outgoing = self
                    .messages
                    .drain(..)
                    .filter(|row| ui.optimistic.contains_key(&row.id))
                    .collect();
                ui.sent_attachments.retain(|id, _| ui.optimistic.contains_key(id));
                let draft = SessionDraft {
                    editor: std::mem::take(&mut self.composer),
                    outgoing,
                    ui: ConversationUiState {
                        attachments: std::mem::take(&mut ui.attachments),
                        sent_attachments: std::mem::take(&mut ui.sent_attachments),
                        optimistic: std::mem::take(&mut ui.optimistic),
                        uncertain: ui.uncertain.take(),
                        queue_then: std::mem::take(&mut ui.queue_then),
                        command: ui.command.take(),
                        pending_interactions: std::mem::take(&mut ui.pending_interactions),
                        goal_mode: ui.goal_mode,
                        goal_mode_session: ui.goal_mode_session.take(),
                        goal_stash: ui.goal_stash.take(),
                        ..Default::default()
                    },
                };
                self.drafts.insert(id, draft);
            }
        }
        let draft = next.as_ref().and_then(|id| self.drafts.remove(id)).unwrap_or_default();
        if self.workspace_run != next {
            self.drop_workspace_run();
        }
        self.selected_session_id = next;
        self.composer = draft.editor;
        self.messages = draft.outgoing;
        self.conversation = draft.ui;
        self.conversation.resume_next_token = resume_next_token;
        // Vue's `answered` is component state: a different thread starts unanswered.
        self.conversation.answered_interaction = false;
        self.conversation.observing = self.conn != ConnState::Demo;
        self.conversation_error = None;
        self.conversation_loading = false;
        self.conversation_status = DeliveryStatus::Idle;
        self.expanded_rows.clear();
        self.clear_session_context();
        self.ensure_mention_host_data();
    }

    /// Nobody knows whether the agent gave a prompt up, so the queue may no longer have it. Its
    /// text goes to its thread's draft rather than being lost. Without an ID, every one does.
    pub(super) fn keep_unanswered_queued(&mut self, message_id: Option<&str>) {
        let open = (&mut self.composer, &mut self.conversation);
        let drafts = self.drafts.values_mut().map(|d| (&mut d.editor, &mut d.ui));
        for (editor, ui) in std::iter::once(open).chain(drafts) {
            let editor = ui.goal_stash.as_mut().unwrap_or(editor);
            let unanswered = ui.queue_then.extract_if(|id, _| message_id.is_none_or(|m| m == id));
            for (_, QueueThen::Edit(text) | QueueThen::Resend(text)) in unanswered {
                editor.finish_composition();
                append_draft(editor, &text);
            }
        }
    }

    pub(super) fn mark_delivery_interrupted(&mut self) {
        self.keep_unanswered_queued(None);
        for ui in std::iter::once(&mut self.conversation)
            .chain(self.drafts.values_mut().map(|d| &mut d.ui))
        {
            for status in ui.optimistic.values_mut() {
                if status.is_none() {
                    *status =
                        Some("Connection lost. Delivery unknown. Check before retrying.".into());
                }
            }
            ui.responding.clear();
            ui.pending_interactions.clear();
            if let Some(command) = ui.command.take() {
                ui.uncertain = Some(command.uncertain("Connection lost.".into()));
            }
            if std::mem::take(&mut ui.restarting) | std::mem::take(&mut ui.starting_new) {
                ui.recovery_error =
                    Some("Connection lost. Check your agents before trying again.".into());
            }
        }
        self.bots.interrupted();
    }

    fn outgoing_owner(&mut self, id: &str) -> Option<(&mut ConversationUiState, &[ChatRow])> {
        if self.conversation.optimistic.contains_key(id) {
            return Some((&mut self.conversation, &self.messages));
        }
        let draft = self.drafts.values_mut().find(|d| d.ui.optimistic.contains_key(id))?;
        Some((&mut draft.ui, &draft.outgoing))
    }
}

/// Keep paged rows independent of the live window. They must never change
/// the receipt used for incremental subscriptions or replace a newer live row.
#[derive(Default)]
pub(crate) struct OlderRows {
    pub rows: Vec<ChatRow>,
    pub cursor: Option<String>,
    pub pending: Option<String>,
    pub error: Option<String>,
    loaded: bool,
}

impl AppState {
    pub fn load_older_rows(&mut self) {
        let older = &self.conversation.older;
        if self.conn != ConnState::Live || older.pending.is_some() {
            return;
        }
        let (Some(cursor), Some(process), Some(net)) =
            (older.cursor.as_deref(), self.active_agent_process_id(), &self.net)
        else {
            return;
        };
        let request = uuid::new_v4();
        let path = format!(
            "/api/agents/{}/older?cursor={}",
            url_encode_component(process),
            url_encode_component(cursor)
        );
        self.conversation.older.pending = Some(request.clone());
        self.conversation.older.error = None;
        net.send(NetCommand::HttpGet {
            id: format!("older:{request}"),
            path,
        });
    }

    pub(super) fn older_reply(
        &mut self,
        request: &str,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let older = &mut self.conversation.older;
        if older.pending.as_deref() != Some(request) {
            return;
        }
        older.pending = None;
        let Some(page) = result.and_then(|v| {
            serde_json::from_value::<patterm_protocol::conversation::OlderPage>(v).ok()
        }) else {
            if error.as_ref().is_some_and(|e| e.contains("cursor expired")) {
                *older = OlderRows::default();
                self.refresh_conversation();
            } else {
                older.error = Some(error.unwrap_or_else(|| "Earlier messages unavailable".into()));
            }
            return;
        };
        let seen: HashSet<_> = self.messages.iter().map(|row| row.id.as_str()).collect();
        let mut rows: Vec<_> = page
            .archived_messages
            .into_iter()
            .filter_map(|v| serde_json::from_value::<super::context::HistoryMessage>(v).ok())
            .filter_map(|m| m.to_row())
            .chain(page.messages.into_iter().map(|m| super::chat_row::from_message(m, false)))
            .collect();
        let mut unique = HashSet::new();
        rows.retain(|row| !seen.contains(row.id.as_str()) && unique.insert(row.id.clone()));
        let start = older.rows.first().or(self.messages.first()).map(|row| row.id.clone());
        // The page is the server's own: it replaces rows kept from a saved copy, which may
        // have gaps and shortened tool output.
        older.rows.retain(|row| !unique.contains(&row.id));
        rows.append(&mut older.rows);
        older.rows = rows;
        let all: Vec<_> = older.rows.iter().chain(&self.messages).collect();
        let added = all.iter().position(|row| Some(&row.id) == start.as_ref()).unwrap_or(0);
        if let Some((old, new)) = crate::views::transcript::renamed_group(
            &all,
            added,
            self.settings.appearance.conversation_agent_messages,
        ) && self.expanded_rows.remove(&old)
        {
            self.expanded_rows.insert(new);
        }
        older.loaded = true;
        older.cursor = page.cursor.filter(|c| !c.is_empty() && Some(c) != older.cursor.as_ref());
    }
}

/// Put text after any draft already there, as OpenCode's own clients do.
fn append_draft(editor: &mut TextEdit, text: &str) {
    let mut draft = std::mem::take(&mut editor.text);
    if draft.trim().is_empty() {
        draft.clear();
    } else {
        draft.push_str(if draft.ends_with('\n') { "\n" } else { "\n\n" });
    }
    draft.push_str(text);
    *editor = TextEdit::new(draft);
}

/// The row a prompt shows as until the harness's own arrives. Its attachments leave out the
/// upload paths, as the harness's do.
fn sent_row(id: &str, text: &str, attachments: &Value) -> ChatRow {
    let attachments = attachments.as_array().into_iter().flatten();
    ChatRow {
        id: id.to_owned(),
        role: Role::User,
        kind: MessageKind::Text,
        text: text.to_owned(),
        attachments: attachments
            .filter_map(|sent| {
                let mut named = sent.as_object()?.clone();
                named.remove("path");
                super::chat_row::attachment(&named)
            })
            .collect(),
        ..ChatRow::default()
    }
}

/// Everything the conversation view needs that is not a transcript row: pending requests,
/// the queue, usage, tasks, the goal, composer selectors, and draft answers.
///
/// The snapshot is authoritative; drafts only hold what the owner is typing.
#[derive(Default, PartialEq)]
enum RestartWake {
    #[default]
    None,
    Deferred,
    Requested,
}

/// Presentation only. Never put an unavailable agent back in the live session list.
pub(crate) struct MissingPeer {
    pub host: String,
    pub host_id: String,
    pub title: String,
}

#[derive(Default)]
pub struct ConversationUiState {
    pub(crate) missing_peer: Option<MissingPeer>,
    pub(crate) older: OlderRows,
    pub snapshot: Option<Snapshot>,
    pub(super) snapshot_owner: Option<String>,
    /// Immutable session placement reported by `AgentConversation`.
    pub placement: Option<SessionPlacement>,
    /// Full sandbox workspace state reported by `AgentConversation` or `/api/sandboxes`.
    pub sandbox: Option<Box<SandboxWorkspace>>,
    pub(super) subscription: String,
    pub(super) control_seen: bool,
    pub(crate) reading: bool,
    pub(crate) epoch: Option<String>,
    restart_wake: RestartWake,
    /// Failed reads of this thread in a row, and when to try again.
    pub(crate) read_failures: u8,
    read_retry_at: Option<f64>,
    buffered: Vec<ConversationEvents>,
    refresh_again: bool,
    /// Chosen labels per `request:question` key (radio choice or checked boxes).
    pub answers: HashMap<String, Vec<String>>,
    /// Free-text drafts per `request:field` key.
    pub drafts: HashMap<String, TextEdit>,
    pub reject_notes: HashMap<String, TextEdit>,
    /// Correlate replies with their originating thread, even across a refresh.
    pending_interactions: HashMap<String, String>,
    pub close_feedback: TextEdit,
    /// Send outcomes by message id: `None` while in flight, `Some(error)` once it failed.
    pub optimistic: HashMap<String, Option<String>>,
    /// Prompts the agent accepted that the server has not listed yet, by message id. Their
    /// rows stay in the transcript until the native row arrives.
    accepted: HashSet<String>,
    /// This client's copies of prompts the queue lists. The queue shows those itself, so the
    /// copies wait here in case a prompt leaves the queue before its native row arrives.
    queued_copies: Vec<ChatRow>,
    /// Prompts waiting in the agent's own queue, drawn after the transcript.
    pub queued_rows: Vec<ChatRow>,
    /// What follows once a queued prompt is taken back, by its queue id.
    queue_then: HashMap<String, QueueThen>,
    /// Rows a live stream wrote since the last snapshot. With the snapshot's
    /// own rows these are everything the server sent; see [`Self::server_rows`].
    pub(super) streamed: HashSet<String>,
    pub task_shelf_open: bool,
    /// The background task whose drawer is open (`IntegratedTaskDrawer.vue`).
    pub task_open: Option<String>,
    /// The open drawer's output, drill trail and reads in flight (`state::task_drawer`).
    pub task_drawer: super::task_drawer::TaskDrawer,
    /// The harness-owned native child open read-only over this conversation.
    pub native_agent: Option<super::task_drawer::NativeAgentSelection>,
    /// The harness reads background task output (`capabilities.features.taskOutput`);
    /// `None` before a conversation names it.
    pub(crate) task_output: Option<bool>,
    /// Another client controls this agent: the composer offers Take control (Vue `!controlling`).
    pub observing: bool,
    /// A permission, question or form was answered in this thread. The phone's
    /// `NextWaitingPill` shows once the owner can be led to the next waiting agent.
    pub answered_interaction: bool,
    /// The composer goal chip's popover (`IntegratedGoalChip.vue`).
    pub goal_open: bool,
    /// Goal mode (`IntegratedComposer.vue` `goalMode`): the next submission sets the agent's
    /// goal. It holds only for `goal_mode_session`, so switching agents leaves it.
    pub goal_mode: bool,
    pub goal_mode_session: Option<String>,
    /// The message draft goal mode borrowed the editor from (Vue `stashedDraft`).
    pub goal_stash: Option<TextEdit>,
    /// A resume or restart is in flight (Vue `restarting`).
    pub restarting: bool,
    /// Why the last resume failed (Vue `recoveryError`).
    pub recovery_error: Option<String>,
    /// The last failure was OpenCode's shared server running an older version than its
    /// CLI, so recovery offers to restart that server (Vue `restartNeedsServer`).
    pub restart_needs_server: bool,
    /// Whether the subtle collapsible `N auto-approved` summary strip is expanded.
    pub auto_approved_open: bool,
    /// A native slash command waiting for the agent's answer (Vue `submission` for a
    /// command). Its draft stays in the editor until the agent accepts it.
    pub command: Option<CommandSend>,
    /// `/new` is starting a fresh conversation (Vue `startingNew`).
    pub starting_new: bool,
    /// `/resume`'s picker (`ResumeConversationDialog.vue`), open for this agent only.
    pub resume: Option<ResumePicker>,
    /// Monotonic token across picker lifetimes, so a late reply cannot collide with a
    /// reopened dialog.
    resume_next_token: u64,
    /// The recovery block's Details disclosure.
    pub recovery_details_open: bool,
    /// A prompt whose delivery the host could not confirm (Vue `submission.state === 'uncertain'`).
    pub uncertain: Option<UncertainSend>,
    /// Requests with a reply in flight (Vue `isResponding`), such as `perm_1` or `queue:q_1`.
    pub responding: HashSet<String>,
    /// A form's validation message, by form id (Vue `formErrors`).
    pub form_errors: HashMap<String, String>,
    /// The form select field (`form:field`) whose options are showing.
    pub form_select_open: Option<String>,
    /// Per-selector state for searchable composer comboboxes (e.g. Model).
    pub selector_combos: HashMap<String, ComboboxState>,
    /// Per-selector state for compact composer selects (e.g. Reasoning, Agent).
    pub selector_selects: HashMap<String, SelectState>,
    default_combo: ComboboxState,
    default_select: SelectState,
    /// Active highlighted row in the inline `@` mention popup.
    pub mention_active: usize,
    /// When the user dismisses `@` mentions with Escape, remember the query so the popup
    /// stays closed until the `@` token changes or the caret leaves it.
    pub mention_dismissed_query: Option<String>,
    /// Active highlighted row in the inline `/` command popup.
    pub slash_active: usize,
    /// The `/query` an Escape dismissed, so the menu stays shut until the query changes.
    pub slash_dismissed_query: Option<String>,
    /// Files attached to the next prompt (`IntegratedComposer.vue:131-148`).
    pub attachments: Vec<ComposerAttachment>,
    /// Attachments sent with each prompt, so a failed send retries with them.
    pub sent_attachments: HashMap<String, Value>,
    /// The phone `IntegratedControlDrawer` bottom sheet.
    pub drawer: ControlDrawerState,
    /// The question each multi-step `QuestionRequest` is showing, by request id.
    pub question_step: HashMap<String, usize>,
    /// Requests whose Send found an unanswered question, so the note shows only after trying.
    pub question_attempted: HashSet<String>,
    /// Answer keys whose "Something else" row is chosen, even before any text is typed.
    pub question_other: HashSet<String>,
    /// `notify_user` requests from the transcript, newest last.
    pub notifies: Vec<NotifyRequest>,
    /// Notify cards the owner acknowledged.
    pub notify_dismissed: HashSet<String>,
}

impl ConversationUiState {
    /// Forget a read whose reply can no longer arrive, such as one lost with its socket.
    /// Ids of rows the server sent. A prompt the agent accepted or held stays
    /// client-only, and out of every saved preview, until its echo arrives.
    pub(super) fn server_rows(&self) -> HashSet<&str> {
        self.snapshot
            .iter()
            .flat_map(|s| s.messages.iter().map(|m| m.id.as_str()))
            .chain(self.streamed.iter().map(String::as_str))
            .collect()
    }

    pub(super) fn reset_read(&mut self) {
        self.reading = false;
        self.refresh_again = false;
        self.buffered.clear();
    }
}

/// A prompt the host could not confirm it delivered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UncertainSend {
    pub message_id: String,
    pub text: String,
    pub message: String,
    /// A native command's name and arguments: Send again repeats the command, not a prompt.
    pub command: Option<(String, String)>,
}

/// A native slash command on its way to the agent (`patterm:agent:command`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSend {
    /// Correlates the reply, which may arrive after the owner switched threads.
    pub token: String,
    pub name: String,
    pub text: String,
    /// The draft as sent, so acceptance clears it only if it is unchanged.
    pub raw: String,
}

impl CommandSend {
    /// The command as one that may or may not have arrived: never resent unasked.
    fn uncertain(self, message: String) -> UncertainSend {
        UncertainSend {
            message_id: format!("command:{}", self.token),
            text: self.raw,
            message,
            command: Some((self.name, self.text)),
        }
    }
}

/// `/resume`'s picker: this harness's resumable conversations in the agent's project,
/// on the agent's host (`ResumeConversationDialog.vue`).
#[derive(Clone, Default)]
pub struct ResumePicker {
    pub query: TextEdit,
    /// The agent the picker was opened from.
    pub process_id: String,
    /// The project to read history from, on the agent's host. `None` when the project
    /// is not linked to that host.
    pub history_project: Option<String>,
    /// An empty or ended tab the resumed conversation replaces, on the same host only.
    pub replace_process_id: Option<String>,
    pub provider: String,
    /// The agent had stopped, so its own conversation is offered too.
    pub current_ended: bool,
    pub results: Vec<ResumeEntry>,
    // The server counts rows before Rune removes live sessions and duplicates.
    next_offset: usize,
    pub has_more: bool,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub highlighted: usize,
    /// Only the newest read may land (Vue `loadToken`).
    pub seq: u64,
    /// The paired host named by the qualified project/process, and its permanent id
    /// when the picker opened. Reads and activation belong to that identity.
    pub(super) host: Option<String>,
    pub(super) peer_id: Option<String>,
    /// Query change waiting for the shared search debounce, and when the first poll lands.
    search_pending: bool,
    search_due_at: Option<f64>,
    /// The activation request sent by this picker, if its reply may still update it.
    pub(super) activation: Option<u64>,
}

/// A search preview segment. Markers 0x02/0x03 fence matched spans, alternating.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchSegment {
    pub text: String,
    pub matched: bool,
}

pub fn match_segments(preview: &str) -> Vec<MatchSegment> {
    preview
        .split(['\u{2}', '\u{3}'])
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
        .map(|(index, part)| MatchSegment {
            text: part.to_owned(),
            matched: index % 2 == 1,
        })
        .collect()
}

impl ConversationUiState {
    fn next_resume_token(&mut self) -> u64 {
        self.resume_next_token = self.resume_next_token.wrapping_add(1).max(1);
        self.resume_next_token
    }
}

/// A resumable conversation, as `GET /api/projects/{id}/history` and `/history/search`
/// return it. Shared with palette and History through the canonical DTO.
pub type ResumeEntry = super::history_source::HistoryEntry;

impl ResumePicker {
    pub fn searching(&self) -> bool {
        !self.query.text.trim().is_empty()
    }

    /// `visible`: a live agent's own conversation is already open; a stopped one's can be
    /// recovered.
    pub fn visible(&self) -> Vec<&ResumeEntry> {
        self.results
            .iter()
            .filter(|entry| {
                self.current_ended || entry.process_id.as_deref() != Some(self.process_id.as_str())
            })
            .collect()
    }
}

const RESUME_PAGE: usize = 50;
const RESUME_SEARCH_LIMIT: usize = 30;
const RESUME_OFFLINE_ERROR: &str = "No connection to the server.";
const RESUME_UNLINKED_ERROR: &str = "This project is not linked to the agent\u{2019}s host.";
const RESUME_HOST_CHANGED: &str =
    "This host changed while Resume was open. Reopen /resume to try again.";

/// Kind of entity offered in the inline `@` mention popup, in the menu's group order
/// (`IntegratedComposer.vue:24-107`): Agents, Bots, Processes, New agents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MentionKind {
    Agent(String),
    Bot(String),
    Process,
    /// A saved preset, on this harness, that the agent can be asked to launch.
    Preset(String),
    /// A harness the agent can be asked to launch.
    Launcher(String),
    /// A live agent of another project on this host.
    OtherProject(String),
}

impl MentionKind {
    /// The menu group this kind belongs to (0 Agents … 3 New agents, 4 Other projects).
    pub fn group(&self) -> u8 {
        match self {
            MentionKind::Agent(_) => 0,
            MentionKind::Bot(_) => 1,
            MentionKind::Process => 2,
            MentionKind::Preset(_) | MentionKind::Launcher(_) => 3,
            MentionKind::OtherProject(_) => 4,
        }
    }
}

/// Which editor an `@` menu serves: an agent's composer, or the new-conversation hero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MentionTarget {
    Composer,
    Hero,
}

/// `launchToken`: `[patterm_preset:name]` or `[patterm_harness:claude]`, which asks the agent
/// to spawn_agent with that preset or harness.
pub fn launch_token(kind: &str, value: &str) -> String {
    format!("[patterm_{kind}:{value}]")
}

/// `outgoingText`: the text as sent, each mention pill replaced by its token (an agent's or
/// process's ID, or a launch token), trimmed.
pub fn outgoing_text(edit: &TextEdit) -> String {
    let mut pills: Vec<(std::ops::Range<usize>, &str)> = edit.pills().collect();
    pills.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(edit.text.len());
    let mut last = 0;
    for (range, token) in pills {
        if range.start < last {
            continue;
        }
        out.push_str(&edit.text[last..range.start]);
        out.push_str(token);
        last = range.end;
    }
    out.push_str(&edit.text[last..]);
    out.trim().to_owned()
}

/// Whether `edit` shows any words. Voice typing and other input methods hold theirs outside
/// `text` until they commit them; `finish_composition` commits them before the text is read.
pub fn has_words(edit: &TextEdit) -> bool {
    !edit.text.trim().is_empty() || edit.preedit().is_some_and(|(text, _)| !text.trim().is_empty())
}

/// The `@` query `edit`'s caret sits in, lowercased, when there is one.
fn mention_query_in(edit: &TextEdit) -> Option<String> {
    let text = &edit.text;
    let caret = edit.focus.min(text.len());
    if !text.is_char_boundary(caret) {
        return None;
    }
    let token = text[..caret].rsplit(char::is_whitespace).next().unwrap_or("");
    let query = token.strip_prefix('@')?;
    query
        .chars()
        .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '/' | '.' | ':'))
        .then(|| query.to_lowercase())
}

/// Replace the typed `@query` in `edit` with a pill for `label` carrying `token`, and continue
/// typing after it.
fn complete_mention_in(edit: &mut TextEdit, token: &str, label: &str) {
    let caret = edit.focus.min(edit.text.len());
    if !edit.text.is_char_boundary(caret) {
        return;
    }
    let head = &edit.text[..caret];
    let typed = head.rsplit(char::is_whitespace).next().unwrap_or("");
    if typed.starts_with('@') {
        let start = caret - typed.len();
        edit.replace_with_pill(start..caret, token, label);
    } else {
        if !edit.text.is_empty() && !edit.text.ends_with(' ') {
            edit.insert(" ");
        }
        edit.insert_pill(token, label);
    }
    edit.insert(" ");
    edit.anchor = edit.focus;
}

/// A token `splitProcessMentions` finds in message text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MentionToken<'a> {
    /// A process ID, perhaps host-qualified such as `beta:process_7`.
    Process(&'a str),
    /// `[patterm_preset:…]` or `[patterm_harness:…]`.
    Launch { kind: &'a str, value: &'a str },
}

/// `\w` as JavaScript reads it without the `u` flag.
fn js_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

/// The launch token at the start of `rest`, as its byte length, kind and value.
fn launch_at(rest: &str) -> Option<(usize, &str, &str)> {
    let kind = ["preset", "harness"].into_iter().find(|kind| {
        rest.strip_prefix("[patterm_")
            .is_some_and(|r| r.starts_with(kind) && r[kind.len()..].starts_with(':'))
    })?;
    let head = "[patterm_".len() + kind.len() + 1;
    let close = rest[head..].find([']', '\n'])?;
    (close > 0 && rest[head + close..].starts_with(']'))
        .then(|| (head + close + 1, kind, &rest[head..head + close]))
}

/// The process ID at the start of `rest` (`(host:)?process_\d+\b`), as its byte length.
fn process_at(rest: &str) -> Option<usize> {
    let unqualified = |r: &str| -> Option<usize> {
        let digits = r.strip_prefix("process_")?;
        let n = digits.bytes().take_while(u8::is_ascii_digit).count();
        (n > 0 && !digits[n..].chars().next().is_some_and(js_word)).then_some("process_".len() + n)
    };
    let host = rest
        .bytes()
        .take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        .count();
    if (1..=32).contains(&host)
        && rest[host..].starts_with(':')
        && !rest.starts_with('-')
        && !rest[..host].ends_with('-')
        && let Some(len) = unqualified(&rest[host + 1..])
    {
        return Some(host + 1 + len);
    }
    unqualified(rest)
}

/// `splitProcessMentions`: the process IDs and launch tokens in `text`, in order, with their
/// byte ranges. A process ID needs a non-word, non-hyphen character (or nothing) before it.
pub fn find_mention_tokens(text: &str) -> Vec<(std::ops::Range<usize>, MentionToken<'_>)> {
    let mut found = Vec::new();
    let mut prev: Option<char> = None;
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if let Some((len, kind, value)) = launch_at(rest) {
            found.push((i..i + len, MentionToken::Launch { kind, value }));
            prev = text[..i + len].chars().next_back();
            i += len;
            continue;
        }
        if !prev.is_some_and(|ch| js_word(ch) || ch == '-')
            && let Some(len) = process_at(rest)
        {
            found.push((i..i + len, MentionToken::Process(&text[i..i + len])));
            prev = text[..i + len].chars().next_back();
            i += len;
            continue;
        }
        let ch = rest.chars().next().unwrap_or(' ');
        prev = Some(ch);
        i += ch.len_utf8();
    }
    found
}

/// How a mention chip is drawn (`MentionChip.vue`): purple while it runs, grey once it has
/// ended, orange for a preset or harness to launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipTone {
    Live,
    Ended,
    Launch,
}

/// Where pressing a mention chip navigates (`ProcessMention.vue` `open`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MentionLink {
    Session(String),
    Bot(String),
    Process { project_id: String, pty_id: String },
}

/// What a mention token shows as: its name, tone, leading icon, and optional link target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionChip {
    pub name: String,
    pub tone: ChipTone,
    /// The harness whose icon leads the chip; `None` with `agent` false draws a terminal.
    pub harness: Option<String>,
    /// An agent or bot, as opposed to a process such as a shell.
    pub agent: bool,
    /// Destination opened on click/tap (`None` for launch tokens and ended terminals).
    pub link: Option<MentionLink>,
}

/// Message text with each resolved token replaced by its chip's name, and where the chips are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MentionDisplay {
    pub text: String,
    pub chips: Vec<(std::ops::Range<usize>, MentionChip)>,
}

/// One candidate row in the inline `@` mention popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionCandidate {
    pub id: String,
    /// The pill's label: the name, as Vue's chip shows it.
    pub label: String,
    /// The name the row shows and matches against.
    pub name: String,
    /// The right-aligned muted note: parent agent, owner, `Bot`, `New agent`, or another project's
    /// name.
    pub detail: Option<String>,
    pub kind: MentionKind,
    /// What the pill sends (`outgoingText`): a process ID or a launch token.
    pub token: String,
}

/// The indices of `name` that match `query` (case-insensitive, first occurrence), for the
/// menu's `font-semibold text-primary` runs (`highlightRuns`).
pub fn mention_match(name: &str, query: &str) -> Option<std::ops::Range<usize>> {
    if query.is_empty() {
        return None;
    }
    // Fold the whole name as `rank_mentions` does, so a final `Σ` becomes `ς` there too.
    // Lowercasing can change a character's byte length or count (`İ`, `ẞ`), which would shift
    // every later offset; only highlight when each folded character keeps its original's
    // length, so offsets into the folded name are offsets into `name`. Filtering still
    // matches such names.
    let lower = name.to_lowercase();
    let mut folded = lower.chars();
    let aligned = name
        .chars()
        .all(|ch| folded.next().is_some_and(|f| f.len_utf8() == ch.len_utf8()))
        && folded.next().is_none();
    if !aligned {
        return None;
    }
    let query = query.to_lowercase();
    let start = lower.find(&query)?;
    let range = start..start + query.len();
    name.get(range.clone()).map(|_| range)
}

/// `rankCommands` for mention rows: exact, prefix, word boundary, then any substring; shorter
/// names win ties, and an empty query keeps the original order.
fn rank_mentions(entries: Vec<MentionCandidate>, query: &str) -> Vec<MentionCandidate> {
    if query.is_empty() {
        return entries;
    }
    let rank = |name: &str| -> Option<u8> {
        let name = name.to_lowercase();
        if name == query {
            return Some(0);
        }
        if name.starts_with(query) {
            return Some(1);
        }
        let index = name.find(query)?;
        let boundary = name[..index].chars().last().is_some_and(|ch| !ch.is_ascii_alphanumeric());
        Some(if boundary { 2 } else { 3 })
    };
    let mut ranked: Vec<(u8, usize, usize, MentionCandidate)> = entries
        .into_iter()
        .enumerate()
        .filter_map(|(order, entry)| rank(&entry.name).map(|r| (r, entry.name.len(), order, entry)))
        .collect();
    ranked.sort_by_key(|(r, len, order, _)| (*r, *len, *order));
    ranked.into_iter().map(|(_, _, _, entry)| entry).collect()
}

/// What a mention calls an agent: its title, or its harness while it has none.
fn mention_label(session: &SessionEntry) -> String {
    if session.title.trim().is_empty() {
        session.harness.clone()
    } else {
        session.title.clone()
    }
}

/// Session statuses that mean the agent's process is gone.
pub fn session_ended(status: &str) -> bool {
    matches!(
        status,
        "exited" | "stopped" | "failed" | "dead" | "closed" | "crashed"
    )
}

/// `taskIsActive`: running, queued or paused.
pub fn task_active(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Running | TaskStatus::Pending | TaskStatus::Paused)
}

/// `taskInlineDetail`: an active or failed task's detail.
pub fn task_inline_detail(task: &Task) -> Option<&str> {
    (task_active(task.status) || task.status == TaskStatus::Failed)
        .then_some(task.detail.as_deref())
        .flatten()
        .filter(|d| !d.is_empty())
}

/// `taskKindLabel`: the native task type as a word.
pub fn task_kind_label(task: &Task) -> String {
    let Some(kind) = task.kind.as_deref() else {
        return "Task".into();
    };
    let known = match kind {
        "local_agent" | "subagent" | "agent" => Some("Agent"),
        "remote_agent" => Some("Remote agent"),
        "in_process_teammate" => Some("Teammate"),
        "local_bash" | "shell" | "bash" => Some("Shell"),
        "local_workflow" | "workflow" => Some("Workflow"),
        "swarm" => Some("Swarm"),
        "team" => Some("Team"),
        "monitor_mcp" | "monitor" => Some("Monitor"),
        _ => None,
    };
    if let Some(known) = known {
        return known.into();
    }
    let words = kind.replace(['_', '-'], " ");
    let words = words.trim();
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Task".into(),
    }
}

/// `taskStatusLabel`.
pub fn task_status_label(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Running => "Running",
        TaskStatus::Pending => "Queued",
        TaskStatus::Paused => "Paused",
        TaskStatus::Completed => "Done",
        TaskStatus::Failed => "Failed",
        TaskStatus::Stopped => "Stopped",
    }
}

/// `taskCountParts(countTasks(tasks))`: `2 running · 1 failed · 3 done`, empty groups left out.
pub fn task_count_parts<'a>(tasks: impl IntoIterator<Item = &'a Task>) -> Vec<String> {
    let tasks: Vec<&Task> = tasks.into_iter().collect();
    let active = tasks.iter().filter(|t| task_active(t.status)).count();
    let failed = tasks.iter().filter(|t| t.status == TaskStatus::Failed).count();
    let finished = tasks.len() - active - failed;
    let mut parts = Vec::new();
    if active > 0 {
        parts.push(format!("{active} running"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if finished > 0 {
        parts.push(format!("{finished} done"));
    }
    parts
}

/// The collapsed shelf's preview: the newest live task with progress, else the newest live one.
pub fn task_latest<'a>(tasks: impl IntoIterator<Item = &'a Task>) -> Option<String> {
    let tasks: Vec<&Task> = tasks.into_iter().collect();
    let live: Vec<&Task> = tasks.iter().rev().copied().filter(|t| task_active(t.status)).collect();
    let task = live.iter().find(|t| task_inline_detail(t).is_some()).or_else(|| live.first())?;
    Some(match task_inline_detail(task) {
        Some(detail) => format!("{} · {detail}", task.label),
        None => task.label.clone(),
    })
}

/// What happens to a queued prompt's text once the agent has given it up.
#[derive(Clone, Debug, PartialEq, Eq)]
enum QueueThen {
    /// Back to the composer, after any draft already there.
    Edit(String),
    /// Sent again as a new prompt.
    Resend(String),
}

/// The client's id for a queued prompt. OpenCode lists its own `msg_<client id>`.
fn queued_client_id(id: &str) -> &str {
    id.strip_prefix("msg_").unwrap_or(id)
}

/// Vue `queueLabel`: what a held or unconfirmed prompt is waiting on.
pub fn queue_label(item: &QueuedMessage) -> &'static str {
    if item.reason.as_deref() == Some("sending") {
        return "Sending…";
    }
    if item.delivery == QueueDelivery::Unconfirmed {
        return "Not confirmed";
    }
    if item.error.is_some() {
        return "Not sent";
    }
    match item.reason.as_deref() {
        Some("compact") => "After compaction",
        Some("review") => "After review",
        Some("provisioning") | Some("sandbox") => "When sandbox is ready",
        _ => "Waiting",
    }
}

impl ConversationUiState {
    pub fn combo(&self, id: &str) -> &ComboboxState {
        self.selector_combos.get(id).unwrap_or(&self.default_combo)
    }

    pub fn combo_mut(&mut self, id: &str) -> &mut ComboboxState {
        self.selector_combos.entry(id.to_owned()).or_default()
    }

    pub fn select(&self, id: &str) -> &SelectState {
        self.selector_selects.get(id).unwrap_or(&self.default_select)
    }

    pub fn select_mut(&mut self, id: &str) -> &mut SelectState {
        self.selector_selects.entry(id.to_owned()).or_default()
    }

    pub fn close_all_pickers(&mut self) {
        for combo in self.selector_combos.values_mut() {
            combo.close();
        }
        for select in self.selector_selects.values_mut() {
            select.close();
        }
    }
    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref()
    }

    pub fn permissions(&self) -> &[Permission] {
        self.snapshot.as_ref().map(|s| s.permissions.as_slice()).unwrap_or_default()
    }

    pub fn questions(&self) -> &[QuestionRequest] {
        self.snapshot.as_ref().map(|s| s.questions.as_slice()).unwrap_or_default()
    }

    pub fn forms(&self) -> &[FormRequest] {
        self.snapshot.as_ref().map(|s| s.forms.as_slice()).unwrap_or_default()
    }

    pub fn queue(&self) -> &[QueuedMessage] {
        self.snapshot.as_ref().map(|s| s.queue.as_slice()).unwrap_or_default()
    }

    /// Vue `shownQueue`: only held or unconfirmed prompts show above the composer; queued and
    /// steering ones live in the transcript.
    pub fn held_queue(&self) -> Vec<&QueuedMessage> {
        self.queue()
            .iter()
            .filter(|q| matches!(q.delivery, QueueDelivery::Held | QueueDelivery::Unconfirmed))
            .collect()
    }

    /// The queue's entry for a transcript row the agent lists as queued or not delivered.
    pub fn queued(&self, id: &str) -> Option<&QueuedMessage> {
        self.queue().iter().find(|item| item.id == id)
    }

    /// Whether a queued prompt is being taken back.
    pub fn taking_back(&self, id: &str) -> bool {
        self.queue_then.contains_key(id)
    }

    /// Whether a row is this client's own copy, which the server has not listed.
    fn is_local(&self, id: &str) -> bool {
        self.optimistic.contains_key(id) || self.accepted.contains(id)
    }

    /// Forget this client's copy of a prompt that will not reach the agent.
    fn discard_copy(&mut self, id: &str) {
        let client = queued_client_id(id);
        self.accepted.remove(client);
        self.queued_copies.retain(|row| row.id != client);
        self.queued_rows.retain(|row| row.id != id);
    }

    /// A prompt send is in flight (Vue `sending`).
    pub fn sending(&self) -> bool {
        self.optimistic.values().any(Option::is_none) || self.command.is_some()
    }

    pub fn is_responding(&self, key: &str) -> bool {
        self.responding.contains(key) || self.pending_interactions.values().any(|id| id == key)
    }

    pub fn tasks(&self) -> &[Task] {
        self.snapshot.as_ref().map(|s| s.tasks.as_slice()).unwrap_or_default()
    }

    pub fn usage(&self) -> Option<&Usage> {
        self.snapshot.as_ref().and_then(|s| s.usage.as_ref())
    }

    pub fn goal(&self) -> Option<&Goal> {
        self.snapshot.as_ref().and_then(|s| s.goal.as_ref())
    }

    pub fn selectors(&self) -> &[ControlSelector] {
        self.snapshot
            .as_ref()
            .map(|s| s.controls.selectors.as_slice())
            .unwrap_or_default()
    }

    /// What a working agent says it's doing, in one line.
    pub fn working_detail(&self) -> Option<String> {
        let snapshot = self.snapshot.as_ref()?;
        snapshot
            .status_detail
            .clone()
            .filter(|_| snapshot.status == DeliveryStatus::Working)
    }

    /// `None` while the send is in flight; `Some(error)` once it failed.
    pub fn send_failure(&self, message_id: &str) -> Option<&str> {
        match self.optimistic.get(message_id) {
            Some(None) => None,
            Some(Some(error)) => Some(error.as_str()),
            None => None,
        }
    }

    pub fn is_send_pending(&self, message_id: &str) -> bool {
        matches!(self.optimistic.get(message_id), Some(None))
    }

    pub fn chosen(&self, key: &str, label: &str) -> bool {
        self.answers.get(key).is_some_and(|chosen| chosen.iter().any(|l| l == label))
    }

    pub fn custom_text(&self, key: &str) -> &str {
        self.drafts.get(key).map(|d| d.text.trim()).unwrap_or("")
    }

    /// Toggle a checkbox choice, or replace a radio choice.
    pub fn toggle_choice(&mut self, key: &str, label: &str, multiple: bool) {
        let chosen = self.answers.entry(key.to_owned()).or_default();
        if multiple {
            if let Some(pos) = chosen.iter().position(|l| l == label) {
                chosen.remove(pos);
            } else {
                chosen.push(label.to_owned());
            }
        } else if chosen.first().map(String::as_str) == Some(label) {
            chosen.clear();
        } else {
            *chosen = vec![label.to_owned()];
        }
    }

    pub fn choose_only(&mut self, key: &str, value: &str) {
        *self.answers.entry(key.to_owned()).or_default() = vec![value.to_owned()];
    }

    /// A question is answerable when it has a chosen label or typed text, or is optional.
    pub fn ready(&self, request: &QuestionRequest, question: &Question) -> bool {
        let key = answer_key(&request.id, &question.key);
        question.optional == Some(true)
            || !self.custom_text(&key).is_empty()
            || self.answers.get(&key).is_some_and(|chosen| !chosen.is_empty())
    }

    /// The reply's `answers`: one list of labels (plus typed text) per question, in order.
    pub fn question_answers(&self, request: &QuestionRequest) -> Vec<Vec<String>> {
        request
            .questions
            .iter()
            .map(|question| {
                let key = answer_key(&request.id, &question.key);
                let mut answer: Vec<String> = self.answers.get(&key).cloned().unwrap_or_default();
                let custom = self.custom_text(&key);
                if !custom.is_empty() {
                    if question.multiple {
                        answer.push(custom.to_owned());
                    } else {
                        answer = vec![custom.to_owned()];
                    }
                }
                answer
            })
            .collect()
    }

    /// The form's reply map, built from the drafts and choices for its visible fields.
    pub fn form_answer(&self, form: &FormRequest) -> Map<String, Value> {
        let mut answer = Map::new();
        for field in &form.fields {
            if !self.field_visible(form, field) {
                continue;
            }
            let key = field_key(&form.id, &field.key);
            let value = match field.kind {
                FormFieldType::String | FormFieldType::External => Value::String(
                    // A select field keeps its choice in `answers`.
                    self.answers
                        .get(&key)
                        .and_then(|chosen| chosen.first())
                        .cloned()
                        .unwrap_or_else(|| self.custom_text(&key).to_owned()),
                ),
                FormFieldType::Number | FormFieldType::Integer => {
                    match parse_number(field, self.custom_text(&key)) {
                        Some(number) => number,
                        None => continue,
                    }
                }
                FormFieldType::Boolean => Value::Bool(self.chosen(&key, "true")),
                FormFieldType::Multiselect => Value::Array(
                    self.answers
                        .get(&key)
                        .map(|chosen| chosen.iter().cloned().map(Value::from).collect())
                        .unwrap_or_default(),
                ),
            };
            answer.insert(field.key.clone(), value);
        }
        answer
    }

    /// Whether a form field's `when` conditions hold for the current answers.
    pub fn field_visible(&self, form: &FormRequest, field: &FormField) -> bool {
        field.when.iter().all(|condition| {
            let key = field_key(&form.id, &condition.key);
            let current = if let Some(chosen) = self.answers.get(&key).and_then(|c| c.first()) {
                Value::String(chosen.clone())
            } else {
                Value::String(self.custom_text(&key).to_owned())
            };
            match condition.op {
                FormConditionOp::Eq => current == condition.value,
                FormConditionOp::Neq => current != condition.value,
            }
        })
    }
}

/// The answers-map key for one question: `request:question`.
pub fn answer_key(request: &str, question: &str) -> String {
    format!("{request}:{question}")
}

/// A number field's typed text as its value, or None when it isn't one.
fn parse_number(field: &FormField, typed: &str) -> Option<Value> {
    match field.kind {
        FormFieldType::Integer => typed.parse::<i64>().ok().map(Value::from),
        _ => typed.parse::<f64>().ok().filter(|number| number.is_finite()).map(Value::from),
    }
}

/// The answers-map key for one form field: `form:field`.
pub fn field_key(form: &str, field: &str) -> String {
    format!("{form}:{field}")
}

impl AppState {
    pub fn insert_mention_pill(&mut self, id: &str, label: &str) {
        let len = self.composer.text.len();
        let needs_space = !self.composer.text.is_empty() && !self.composer.text.ends_with(' ');
        if needs_space {
            self.composer.text.push(' ');
        }
        let start = self.composer.text.len();
        self.composer.text.push_str(label);
        let end = self.composer.text.len();
        self.composer.replace_with_pill(start..end, id, label);
        self.composer.text.push(' ');
        let caret = self.composer.text.len().max(len);
        self.composer.anchor = caret;
        self.composer.focus = caret;
    }

    /// The editor whose `@` menu is on screen: the hero on the new-conversation page, else the
    /// agent's composer.
    pub fn mention_target(&self) -> MentionTarget {
        if self.tab == super::Tab::NewConversation && !self.shell.new_agent_open {
            MentionTarget::Hero
        } else {
            MentionTarget::Composer
        }
    }

    /// The paired host the `@` menu's presets and harnesses belong to: the active agent's
    /// host in a thread, or the chosen project's host in the new-agent composer. `None` is
    /// this host.
    pub fn mention_target_host(&self) -> Option<String> {
        match self.mention_target() {
            MentionTarget::Hero => self.launch_target_host(),
            MentionTarget::Composer => match self.active_session() {
                Some(session) => session.host.clone(),
                None => self.active_project().and_then(|project| project.host.clone()),
            },
        }
    }

    fn mention_editor(&self) -> &TextEdit {
        match self.mention_target() {
            MentionTarget::Composer => &self.composer,
            MentionTarget::Hero => &self.shell.launch_prompt,
        }
    }

    /// The `@` query the composer's caret sits in, lowercased, when there is one.
    pub fn composer_mention_query(&self) -> Option<String> {
        mention_query_in(self.mention_editor())
    }

    /// Replace the typed `@query` with a mention pill for `label` that sends `token`, and
    /// continue typing after it.
    pub fn complete_mention(&mut self, token: &str, label: &str) {
        let edit = match self.mention_target() {
            MentionTarget::Composer => &mut self.composer,
            MentionTarget::Hero => &mut self.shell.launch_prompt,
        };
        complete_mention_in(edit, token, label);
        self.conversation.mention_active = 0;
        self.conversation.mention_dismissed_query = None;
        self.ensure_mention_host_data();
    }

    /// The active `@` mention query when the popup should be shown (returns `None` when the
    /// user explicitly dismissed the popup for the current query via Escape or outside press).
    pub fn active_mention_query(&self) -> Option<String> {
        if self.mention_target() == MentionTarget::Composer && self.goal_mode() {
            return None;
        }
        let query = self.composer_mention_query()?;
        if self.conversation.mention_dismissed_query.as_deref() == Some(query.as_str()) {
            None
        } else {
            Some(query)
        }
    }

    /// Called whenever the composer text or caret changes. Clears a prior Escape dismissal once
    /// the `@` token changes and resets the highlight to the top match.
    pub fn on_composer_changed(&mut self) {
        let current = self.composer_mention_query();
        if self.conversation.mention_dismissed_query != current {
            self.conversation.mention_dismissed_query = None;
            self.conversation.mention_active = 0;
        }
        let slash = self.composer_slash_query();
        if self.conversation.slash_dismissed_query != slash {
            self.conversation.slash_dismissed_query = None;
            self.conversation.slash_active = 0;
        }
        self.ensure_mention_host_data();
    }

    /// Dismiss the inline `@` mention popup for the current `@query` token.
    pub fn dismiss_mentions(&mut self) {
        self.conversation.mention_dismissed_query = self.composer_mention_query();
        self.conversation.mention_active = 0;
        self.ensure_mention_host_data();
    }

    /// `mentionLaunchers`: presets for the installed harnesses, in their saved order, then the
    /// harnesses. A preset name that another preset shares (any harness, any case) is sent as
    /// `harness/name`, since spawn_agent needs the harness to tell them apart.
    fn mention_launchers(&self) -> Vec<MentionCandidate> {
        let host = self.mention_target_host();
        let installed = self.mention_installed_harnesses(host.as_deref());
        let presets = self.mention_presets_for(host.as_deref());
        let shared = |index: usize, name: &str| {
            let name = name.to_lowercase();
            presets
                .iter()
                .enumerate()
                .any(|(other, preset)| other != index && preset.name.to_lowercase() == name)
        };
        let mut rows: Vec<MentionCandidate> = presets
            .iter()
            .enumerate()
            .filter(|(_, preset)| installed.contains(&preset.harness))
            .map(|(index, preset)| {
                let harness = preset.harness.as_str();
                let value = if shared(index, &preset.name) {
                    format!("{harness}/{}", preset.name)
                } else {
                    preset.name.clone()
                };
                MentionCandidate {
                    id: format!("preset:{}", preset.id),
                    label: preset.name.clone(),
                    name: preset.name.clone(),
                    detail: Some(format!("{} preset", preset.harness.short_label())),
                    kind: MentionKind::Preset(harness.into()),
                    token: launch_token("preset", &value),
                }
            })
            .collect();
        rows.extend(installed.into_iter().map(|harness| MentionCandidate {
            id: format!("launch:{}", harness.as_str()),
            label: harness.short_label().into(),
            name: harness.short_label().into(),
            detail: Some("New agent".into()),
            kind: MentionKind::Launcher(harness.as_str().into()),
            token: launch_token("harness", harness.as_str()),
        }));
        rows
    }

    /// The project the `@` menu draws agents and processes from: the hero's launch target, or
    /// the selected project.
    fn mention_project(&self) -> Option<&str> {
        match self.mention_target() {
            MentionTarget::Hero => self
                .active_project()
                .map(|p| p.id.as_str())
                .or(self.selected_project_id.as_deref()),
            MentionTarget::Composer => self.selected_project_id.as_deref(),
        }
    }

    /// The agent being messaged, which the menu leaves out; the hero messages no one yet.
    fn mention_self(&self) -> Option<&str> {
        match self.mention_target() {
            MentionTarget::Hero => None,
            MentionTarget::Composer => self.active_agent_process_id(),
        }
    }

    /// Live agents of this host's other projects, each with its project's name. None when the
    /// agent being messaged is on a paired host, which can't reach them. Bots' hidden projects
    /// aren't in `projects`, so theirs are left out.
    fn other_project_agents(&self) -> impl Iterator<Item = (&SessionEntry, &str)> {
        let own = self.mention_self();
        let current = self.mention_project().filter(|_| self.mention_target_host().is_none());
        self.sessions
            .iter()
            .filter(move |session| {
                current.is_some_and(|id| session.project_id != id)
                    && session.host.is_none()
                    && !session.process_id.is_empty()
                    && Some(session.process_id.as_str()) != own
                    && !session_ended(&session.status)
            })
            .filter_map(|session| {
                let project = self
                    .projects
                    .iter()
                    .find(|p| p.id == session.project_id && p.host.is_none())?;
                Some((session, project.name.as_str()))
            })
    }

    /// Filtered mention candidates for the composer `@query`: the current project's, then
    /// agents of other projects.
    pub fn mention_candidates(&self) -> Vec<MentionCandidate> {
        let Some(query) = self.active_mention_query() else {
            return Vec::new();
        };
        let project = self.mention_project();
        let own = self.mention_self();
        let title_of = |session_id: &str| {
            self.sessions.iter().find(|s| s.id == session_id).map(|s| s.title.clone())
        };

        // Agents: live ones in this project, without the agent being messaged.
        let agents: Vec<MentionCandidate> = self
            .sessions
            .iter()
            .filter(|sess| project.is_none_or(|id| sess.project_id == id))
            .filter(|sess| {
                !sess.process_id.is_empty()
                    && Some(sess.process_id.as_str()) != own
                    && !session_ended(&sess.status)
            })
            .map(|session| MentionCandidate {
                id: format!("agent:{}", session.id),
                label: mention_label(session),
                name: session.title.clone(),
                detail: session.parent_id.as_deref().and_then(title_of),
                kind: MentionKind::Agent(session.harness.clone()),
                token: session.process_id.clone(),
            })
            .collect();
        // Bots that are running, which the agent messages with send_message. A
        // paired host's agent can't reach this host's bots.
        let local = self.mention_target_host().is_none();
        let bots: Vec<MentionCandidate> = self
            .bots
            .bots
            .iter()
            .filter(|bot| local && bot.enabled && !bot.remote)
            .filter_map(|bot| {
                let process_id = bot.process_id.as_deref().filter(|id| Some(*id) != own)?;
                Some(MentionCandidate {
                    id: format!("bot:{}", bot.id),
                    label: bot.name.clone(),
                    name: bot.name.clone(),
                    detail: Some("Bot".into()),
                    kind: MentionKind::Bot(bot.harness.clone()),
                    token: process_id.to_owned(),
                })
            })
            .collect();
        let processes: Vec<MentionCandidate> = self
            .processes
            .iter()
            .filter(|p| project.is_none_or(|id| p.project_id == id))
            .map(|process| MentionCandidate {
                id: format!("proc:{}", process.id),
                label: process.name.clone(),
                name: process.name.clone(),
                detail: process.owner_process_id.as_deref().and_then(|owner| {
                    self.sessions.iter().find(|s| s.process_id == owner).map(|s| s.title.clone())
                }),
                kind: MentionKind::Process,
                token: process.id.clone(),
            })
            .collect();

        let elsewhere: Vec<MentionCandidate> = self
            .other_project_agents()
            .map(|(session, project)| {
                let label = mention_label(session);
                MentionCandidate {
                    id: format!("agent:{}", session.id),
                    name: label.clone(),
                    label,
                    detail: Some(project.to_owned()),
                    kind: MentionKind::OtherProject(session.harness.clone()),
                    token: session.process_id.clone(),
                }
            })
            .collect();

        let mut entries = rank_mentions(agents, &query);
        entries.extend(rank_mentions(bots, &query));
        entries.extend(rank_mentions(processes, &query));
        entries.extend(rank_mentions(self.mention_launchers(), &query));
        entries.extend(rank_mentions(elsewhere, &query));
        entries
    }

    // Unique preset tokens omit the harness. Resolve them on the same host as
    // the menu without changing the token sent to the agent or fetching data.
    fn launch_chip(&self, kind: &str, value: &str) -> MentionChip {
        use patterm_protocol::harnesses::HarnessId;
        let parse = |id: &str| HarnessId::ALL.into_iter().find(|h| h.as_str() == id);
        let (name, harness) = if kind == "harness" {
            let harness = parse(value);
            (harness.map(HarnessId::short_label).unwrap_or(value), harness)
        } else if let Some((harness, name)) = value.split_once('/')
            && let Some(harness) = parse(harness)
        {
            (name, Some(harness))
        } else {
            let host = self.mention_target_host();
            let name = value.to_lowercase();
            let mut matching = self
                .mention_presets_for(host.as_deref())
                .iter()
                .filter(|p| p.name.to_lowercase() == name);
            let first = matching.next();
            let unique = first.filter(|_| matching.next().is_none());
            (value, unique.map(|p| p.harness))
        };
        MentionChip {
            name: name.to_owned(),
            tone: ChipTone::Launch,
            harness: harness.map(|h| h.as_str().to_owned()),
            agent: true,
            link: None,
        }
    }

    /// Each pill in `edit`, by token, styled the way its message chip will be.
    pub fn pill_styles(&self, edit: &TextEdit) -> HashMap<String, rune::PillStyle> {
        edit.pills()
            .filter_map(|(_, token)| {
                let chip = self.mention_chip(token)?;
                Some((token.to_owned(), crate::views::transcript::mention_pill_style(&chip)))
            })
            .collect()
    }

    fn mention_context_host(&self) -> Option<String> {
        if self.tab == super::Tab::Bots {
            return self.bots.selected().and_then(|b| b.host.clone());
        }
        match self.mention_target() {
            MentionTarget::Hero => self.launch_target_host(),
            MentionTarget::Composer => self.active_session().and_then(|s| s.host.clone()),
        }
    }

    /// `ProcessMention` / `launchPart`: what a pill or message token shows as. Process IDs that
    /// name nothing known stay plain text (`None`); an unqualified ID in a paired host's
    /// conversation names that host's agent.
    pub fn mention_chip(&self, token: &str) -> Option<MentionChip> {
        match find_mention_tokens(token).as_slice() {
            [(range, MentionToken::Launch { kind, value })] if range.len() == token.len() => {
                Some(self.launch_chip(kind, value))
            }
            // A composer pill already names its process, whatever its ID looks like.
            _ => self.process_chip(token),
        }
    }

    fn process_chip(&self, id: &str) -> Option<MentionChip> {
        let qualified = (!id.contains(':'))
            .then(|| self.mention_context_host())
            .flatten()
            .map(|host| format!("{host}:{id}"));
        let id = qualified.as_deref().unwrap_or(id);
        let mut sessions = self.sessions.iter().filter(|s| s.process_id == id);
        let first = sessions.clone().next();
        if let Some(session) = sessions.find(|s| !session_ended(&s.status)).or(first) {
            return Some(MentionChip {
                name: mention_label(session),
                tone: if session_ended(&session.status) {
                    ChipTone::Ended
                } else {
                    ChipTone::Live
                },
                harness: Some(session.harness.clone()),
                agent: true,
                link: Some(MentionLink::Session(session.id.clone())),
            });
        }
        if let Some(run) = self.held_workspace_run(|s| s.process_id.as_deref() == Some(id)) {
            return Some(MentionChip {
                name: mention_label(&run),
                tone: if session_ended(&run.status) {
                    ChipTone::Ended
                } else {
                    ChipTone::Live
                },
                harness: Some(run.harness),
                agent: true,
                link: Some(MentionLink::Session(run.id)),
            });
        }
        if let Some(bot) = self.bots.bots.iter().find(|b| b.process_id.as_deref() == Some(id)) {
            return Some(MentionChip {
                name: bot.name.clone(),
                tone: ChipTone::Live,
                harness: Some(bot.harness.clone()),
                agent: true,
                link: Some(MentionLink::Bot(bot.id.clone())),
            });
        }
        let process = self.processes.iter().find(|p| p.id == id)?;
        let running = process.status == "running";
        let openable = running && !process.pty_process_id.is_empty();
        Some(MentionChip {
            name: process.name.clone(),
            tone: if running {
                ChipTone::Live
            } else {
                ChipTone::Ended
            },
            harness: None,
            agent: false,
            link: openable.then(|| MentionLink::Process {
                project_id: process.project_id.clone(),
                pty_id: process.pty_process_id.clone(),
            }),
        })
    }

    /// Navigate to the conversation, bot, or running terminal named by a mention chip
    /// (`ProcessMention.vue` `open`).
    pub fn open_mention(&mut self, target: &MentionLink) {
        match target {
            MentionLink::Session(session_id) => {
                if !self.can_open_session(session_id) {
                    return;
                }
                self.close_task();
                self.leave_phone_bots();
                self.shell.mobile_section = super::shell::MobileSection::Threads;
                self.select_session(session_id);
            }
            MentionLink::Bot(bot_id) => {
                if !self.bots.bots.iter().any(|b| b.id == *bot_id) {
                    return;
                }
                self.close_task();
                self.bots.work_log_open = false;
                self.open_bot(bot_id);
            }
            MentionLink::Process { project_id, pty_id } => {
                if !self.processes.iter().any(|p| {
                    p.project_id == *project_id
                        && p.pty_process_id == *pty_id
                        && p.status == "running"
                }) {
                    return;
                }
                self.close_task();
                self.leave_phone_bots();
                if self.selected_project_id.as_deref() != Some(project_id.as_str()) {
                    self.select_project(project_id);
                }
                self.shell.mobile_section = super::shell::MobileSection::Terminals;
                self.select_pty(pty_id);
            }
        }
    }

    /// Message text as a transcript shows it (`MentionPart`): each known process ID and every
    /// launch token becomes its chip's name, the text around it untouched.
    pub fn mention_display(&self, text: &str) -> MentionDisplay {
        let mut out = MentionDisplay {
            text: String::with_capacity(text.len()),
            chips: Vec::new(),
        };
        let mut last = 0;
        for (range, token) in find_mention_tokens(text) {
            let chip = match token {
                MentionToken::Launch { kind, value } => Some(self.launch_chip(kind, value)),
                MentionToken::Process(id) => self.process_chip(id),
            };
            let Some(chip) = chip.filter(|chip| !chip.name.is_empty()) else {
                continue;
            };
            out.text.push_str(&text[last..range.start]);
            let start = out.text.len();
            out.text.push_str(&chip.name);
            out.chips.push((start..out.text.len(), chip));
            last = range.end;
        }
        out.text.push_str(&text[last..]);
        out
    }

    /// Whether `@` offers anything at all (Vue `mentionable`); without it `@` is plain text and
    /// the placeholder leaves it out.
    pub fn mentionable(&self) -> bool {
        let project = self.mention_project();
        let own = self.mention_self();
        self.sessions.iter().any(|sess| {
            project.is_none_or(|id| sess.project_id == id)
                && Some(sess.process_id.as_str()) != own
                && !session_ended(&sess.status)
        }) || self.processes.iter().any(|p| project.is_none_or(|id| p.project_id == id))
            || self.bots.bots.iter().any(|b| b.enabled && b.process_id.is_some() && !b.remote)
            || self.other_project_agents().next().is_some()
            || !self
                .mention_installed_harnesses(self.mention_target_host().as_deref())
                .is_empty()
    }

    /// Keyboard handler attached to the composer `TextArea::on_key_preview`: drives Up/Down,
    /// Ctrl+N/P, PageUp/PageDown, Tab/Enter, and Escape when the inline `@` mention popup is open.
    pub fn handle_composer_mention_key(&mut self, ev: &KeyEvent) -> bool {
        if self.active_mention_query().is_none() {
            return false;
        }
        let entries = self.mention_candidates();
        let no_mods =
            !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd && !ev.mods.logo && !ev.mods.shift;
        if ev.key == Key::Tab && no_mods {
            let Some(entry) =
                entries.get(self.conversation.mention_active.min(entries.len().saturating_sub(1)))
            else {
                return false;
            };
            let (token, label) = (entry.token.clone(), entry.label.clone());
            self.complete_mention(&token, &label);
            return true;
        }
        match NavPolicy::search_list(false).decode(ev, 6) {
            Some(NavAction::Escape) => {
                self.dismiss_mentions();
                true
            }
            Some(NavAction::Move { step, .. }) => {
                if let Some(next) = step.target(
                    Some(self.conversation.mention_active.min(entries.len().saturating_sub(1))),
                    entries.len(),
                    true,
                ) {
                    self.conversation.mention_active = next;
                    true
                } else {
                    false
                }
            }
            Some(NavAction::Activate) => {
                let Some(entry) = entries
                    .get(self.conversation.mention_active.min(entries.len().saturating_sub(1)))
                else {
                    return false;
                };
                let (token, label) = (entry.token.clone(), entry.label.clone());
                self.complete_mention(&token, &label);
                true
            }
            _ => false,
        }
    }

    pub(super) fn prompt_target_ready(&self) -> bool {
        self.conversation_controlling()
            && (self.conn != ConnState::Live
                || (self.net.is_some() && self.active_agent_process_id().is_some()))
    }

    pub fn prompt_pending(&self) -> bool {
        self.conversation.sending()
            || self.conversation.uncertain.is_some()
            || self.conversation.restarting
            || self.conversation.starting_new
    }

    /// What the open agent is doing, its pending prompts included.
    pub fn turn_status(&self) -> DeliveryStatus {
        if matches!(
            self.conversation_status,
            DeliveryStatus::Working | DeliveryStatus::Error
        ) {
            self.conversation_status
        } else if !self.conversation.permissions().is_empty() {
            DeliveryStatus::Permission
        } else if !self.conversation.questions().is_empty() || !self.conversation.forms().is_empty()
        {
            DeliveryStatus::Question
        } else {
            DeliveryStatus::Idle
        }
    }

    /// The agent is mid-turn. A pending approval or question still is: Vue keeps `Working…`
    /// and Stop.
    pub fn turn_running(&self) -> bool {
        !self.conversation_ended()
            && !matches!(self.turn_status(), DeliveryStatus::Idle | DeliveryStatus::Error)
    }

    /// The composer holds a goal to set, not a message.
    pub fn composing_goal(&self) -> bool {
        self.goal_mode() && !self.conversation_ended()
    }

    fn has_draft(&self) -> bool {
        has_words(&self.composer) || !self.conversation.attachments.is_empty()
    }

    /// Vue `stoppable`: Stop replaces Send while the draft is empty or can't go yet.
    pub fn can_stop_turn(&self) -> bool {
        self.turn_running()
            && !self.composing_goal()
            && self.conversation_controlling()
            && !self.can_send_message()
    }

    /// Vue `canSend`, for the Send button and Enter alike. A goal needs only text.
    pub fn can_send_message(&self) -> bool {
        if !self.conversation_controlling() {
            return false;
        }
        if self.composing_goal() {
            return has_words(&self.composer);
        }
        let ui = &self.conversation;
        !ui.restarting
            && !ui.starting_new
            && ui.command.is_none()
            && !ui.uncertain.as_ref().is_some_and(|send| send.command.is_some())
            && (!self.prompt_pending() || self.slash_command(&outgoing_text(&self.composer)).is_none())
            && self.has_draft()
            // Uploads must finish, and failed or remote files come off first.
            && self.attachments_block_send().is_none()
            && (!self.conversation_ended() || self.drafts_recovery_command())
    }

    /// `recoveryCommand`: a stopped agent takes only `/resume`, or `/restart` alone.
    fn drafts_recovery_command(&self) -> bool {
        self.slash_command(&outgoing_text(&self.composer))
            .is_some_and(|(name, text)| name == "resume" || text.is_empty())
    }

    pub fn send_chat_message(&mut self) {
        if !self.can_change() || !self.prompt_target_ready() || !self.can_send_message() {
            return;
        }
        self.composer.finish_composition();
        if self.composing_goal() {
            self.submit_goal();
            return;
        }
        // Pills go out as their tokens, process IDs or launch tokens (`outgoingText`).
        let raw = outgoing_text(&self.composer);
        // `sendRequest`: a known `/name` runs as a command; any other text is a prompt.
        if let Some((name, text)) = self.slash_command(&raw) {
            if is_patterm_command(&name) {
                self.composer = TextEdit::new("");
                self.ensure_mention_host_data();
                self.run_patterm_command(&name, &text);
            } else {
                self.send_native_command(name, text, raw);
            }
            return;
        }
        let attachments = Value::Array(
            self.conversation
                .attachments
                .iter()
                .filter_map(|attachment| {
                    attachment.path.as_ref().map(|path| {
                        serde_json::json!({
                            "path": path,
                            "name": attachment.name,
                            "mime": attachment.mime,
                        })
                    })
                })
                .collect(),
        );
        self.conversation.attachments.clear();
        self.composer = TextEdit::new("");
        self.ensure_mention_host_data();

        self.push_prompt(&raw, attachments);
    }

    /// Send a prompt under a new id. Its row shows at once, pending until the harness
    /// accepts it. Returns `Some(message_id)` when a live RPC was dispatched, or
    /// `None` when accepted locally in demo mode.
    fn push_prompt(&mut self, text: &str, attachments: Value) -> Option<String> {
        self.next_msg_seq += 1;
        let message_id = uuid::new_v4();
        self.messages.push(sent_row(&message_id, text, &attachments));
        self.conversation
            .sent_attachments
            .insert(message_id.clone(), attachments.clone());
        self.conversation.optimistic.insert(message_id.clone(), None);
        if !self.send_prompt(&message_id, text, attachments) {
            // Demo mode: there is no harness to answer, so accept it locally.
            self.conversation.optimistic.remove(&message_id);
            return None;
        }
        Some(message_id)
    }

    /// Resend a prompt whose send failed, reusing its message id: the host answers a repeated
    /// id instead of delivering the prompt twice.
    pub fn retry_send(&mut self, message_id: &str) {
        if !self.can_change()
            || !self.conversation_controlling()
            || self.conversation.send_failure(message_id).is_none()
            || self.active_conversation_sandbox().is_some_and(|info| {
                matches!(
                    info.state,
                    SandboxState::Failed
                        | SandboxState::Cancelled
                        | SandboxState::Cancelling
                        | SandboxState::Destroyed
                        | SandboxState::Destroying
                )
            })
        {
            return;
        }
        let Some(text) = self
            .messages
            .iter()
            .find(|row| row.id == message_id)
            .map(|row| row.text.clone())
        else {
            return;
        };
        self.conversation.optimistic.insert(message_id.to_owned(), None);
        let attachments = self
            .conversation
            .sent_attachments
            .get(message_id)
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        if !self.send_prompt(message_id, &text, attachments) {
            self.conversation.optimistic.remove(message_id);
        }
    }

    /// Offline fixture: a prompt whose delivery failed, so Retry is visible without a socket.
    pub fn demo_failed_send(&mut self) {
        let message_id = "m_demo_failed".to_owned();
        self.messages.push(ChatRow {
            id: message_id.clone(),
            role: Role::User,
            kind: MessageKind::Text,
            text: "Also wire the close-request card and snooze banner.".into(),
            ..ChatRow::default()
        });
        self.conversation.optimistic.insert(
            message_id,
            Some("The socket closed before the agent accepted this prompt".into()),
        );
    }

    fn send_prompt(&self, message_id: &str, text: &str, attachments: Value) -> bool {
        self.agent_rpc(
            format!("agent_send:{message_id}"),
            "patterm:agent:send",
            serde_json::json!({
                "enqueue": true,
                "message_id": message_id,
                "text": text,
                "references": [],
                "attachments": attachments,
            }),
        )
    }

    /// A figure's `patterm.answer` or MCP App message: send the choice as an
    /// ordinary user prompt through the same optimistic/delivery path as the
    /// composer, without touching the draft. Returns `None` if this window
    /// cannot send, `Some(None)` when accepted locally (demo mode), or
    /// `Some(Some(message_id))` while awaiting the live server send reply.
    pub(super) fn send_figure_answer_prompt(&mut self, text: &str) -> Option<Option<String>> {
        if !self.figures_can_answer() {
            return None;
        }
        Some(self.push_prompt(text, Value::Array(Vec::new())))
    }

    /// Send one agent write over the socket. Only a live, controlling client writes.
    fn agent_rpc(&self, id: String, tool: &str, arguments: Value) -> bool {
        if self.conn != ConnState::Live {
            return false;
        }
        let (Some(net), Some(proc_id)) = (&self.net, self.active_agent_process_id()) else {
            return false;
        };
        let mut arguments = arguments;
        if let Some(object) = arguments.as_object_mut() {
            object.insert("process_id".into(), Value::String(proc_id.to_owned()));
        }
        net.send(NetCommand::Rpc {
            id,
            tool: tool.into(),
            arguments,
        });
        true
    }

    pub(crate) fn on_agent_send_reply(&mut self, message_id: &str, result: Option<&Value>) {
        let delivery = result
            .and_then(|value| serde_json::from_value::<AgentSent>(value.clone()).ok())
            .map(|sent| sent.delivery);
        let accepted = matches!(
            delivery,
            Some(DeliveryOutcome::Accepted) | Some(DeliveryOutcome::Held)
        );
        self.settle_figure_answer(message_id, accepted);
        let Some((ui, messages)) = self.outgoing_owner(message_id) else {
            return;
        };
        match delivery {
            Some(DeliveryOutcome::Accepted) | Some(DeliveryOutcome::Held) => {
                self.accept_delivery(message_id);
            }
            Some(DeliveryOutcome::Dropped) => {
                ui.optimistic
                    .insert(message_id.to_owned(), Some("The agent dropped this prompt".into()));
            }
            Some(DeliveryOutcome::Uncertain) | None => {
                ui.optimistic.insert(message_id.to_owned(), Some("Delivery uncertain".into()));
                let text = messages
                    .iter()
                    .find(|row| row.id == message_id)
                    .map(|row| row.text.clone())
                    .unwrap_or_default();
                ui.uncertain = Some(UncertainSend {
                    message_id: message_id.to_owned(),
                    text,
                    message: "The agent did not confirm it received this prompt.".into(),
                    command: None,
                });
            }
        }
    }

    pub(crate) fn on_agent_send_failed(&mut self, message_id: &str, error: String) {
        self.settle_figure_answer(message_id, false);
        if self.conversation.optimistic.contains_key(message_id) {
            self.conversation.optimistic.insert(message_id.to_owned(), Some(error));
            let non_ready_sandbox = self
                .active_conversation_sandbox()
                .is_some_and(|info| info.state != SandboxState::Ready);
            if non_ready_sandbox
                && self.composer.text.trim().is_empty()
                && let Some(text) = self
                    .messages
                    .iter()
                    .find(|row| row.id == message_id)
                    .map(|row| row.text.clone())
                    .filter(|t| !t.trim().is_empty())
            {
                self.composer = TextEdit::new(text);
            }
            return;
        }
        let Some((session_id, rejected_text)) = self
            .drafts
            .iter_mut()
            .find(|(_, d)| d.ui.optimistic.contains_key(message_id))
            .map(|(sid, d)| {
                d.ui.optimistic.insert(message_id.to_owned(), Some(error));
                let text = d
                    .outgoing
                    .iter()
                    .find(|row| row.id == message_id)
                    .map(|row| row.text.clone())
                    .filter(|t| !t.trim().is_empty());
                (sid.clone(), text)
            })
        else {
            return;
        };
        let non_ready_sandbox = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .and_then(|s| s.sandbox.as_ref())
            .is_some_and(|sb| sb.state != SandboxState::Ready)
            || self
                .sandboxes
                .workspaces
                .values()
                .any(|ws| ws.session_id == session_id && ws.state != SandboxState::Ready);
        if non_ready_sandbox
            && let Some(text) = rejected_text
            && let Some(draft) = self.drafts.get_mut(&session_id)
            && draft.editor.text.trim().is_empty()
        {
            draft.editor = TextEdit::new(text);
        }
    }

    /// Stop the running turn.
    pub fn interrupt_agent(&mut self) {
        if !self.can_change() {
            return;
        }
        if !self.agent_rpc(
            "agent_interrupt".into(),
            "patterm:agent:interrupt",
            serde_json::json!({}),
        ) {
            self.conversation_status = DeliveryStatus::Idle;
            for row in &mut self.messages {
                row.streaming = false;
            }
        }
    }

    fn send_interaction(&mut self, key: &str, tool: &str, args: Value) -> bool {
        if !self.can_change()
            || !self.conversation_controlling()
            || self.conversation.is_responding(key)
        {
            return false;
        }
        if self.conn == ConnState::Demo {
            return true;
        }
        let token = uuid::new_v4();
        if !self.agent_rpc(format!("interaction:{token}"), tool, args) {
            return false;
        }
        self.conversation.pending_interactions.insert(token, key.into());
        true
    }

    pub(super) fn interaction_reply(&mut self, token: &str, ok: bool, error: Option<String>) {
        if !ok {
            self.action_failed(error, "Could not send reply");
        }
        let Some(key) = self.conversation.pending_interactions.remove(token) else {
            for draft in self.drafts.values_mut() {
                if draft.ui.pending_interactions.remove(token).is_some() {
                    break;
                }
            }
            return;
        };
        if !ok {
            self.refresh_conversation();
            return;
        }
        if key != "close" {
            self.conversation.answered_interaction = true;
        }
        // A snapshot can restore an optimistically hidden card before the ack.
        self.conversation.forget_request(&key);
    }

    /// Hides a card whose answer is on its way. What was typed stays until
    /// the answer is taken, so a refused one can be sent again.
    fn request_answered(&mut self, request_id: &str) {
        if self.conn == ConnState::Demo {
            self.conversation.forget_request(request_id);
            self.conversation.answered_interaction = true;
        } else {
            self.conversation.hide_request(request_id);
        }
    }

    pub fn reply_permission(&mut self, request_id: &str, choice: PermissionChoice) {
        // The card leaves the snapshot below; a queued second click must not reply twice.
        if !self.conversation.permissions().iter().any(|p| p.id == request_id) {
            return;
        }
        let message = self
            .conversation
            .reject_notes
            .get(request_id)
            .map(|note| note.text.trim())
            .unwrap_or_default()
            .to_owned();
        let mut arguments = serde_json::json!({ "request_id": request_id, "reply": choice });
        if choice == PermissionChoice::Reject && !message.is_empty() {
            arguments["message"] = Value::String(message);
        }
        if !self.send_interaction(request_id, "patterm:agent:permission", arguments) {
            return;
        }
        self.request_answered(request_id);
    }

    pub fn reply_question(&mut self, request: &QuestionRequest) {
        let answers = self.conversation.question_answers(request);
        if !self.conversation.questions().iter().any(|item| item.id == request.id) {
            return;
        }
        if !self.send_interaction(
            &request.id,
            "patterm:agent:question",
            serde_json::json!({ "request_id": request.id, "answers": answers }),
        ) {
            return;
        }
        self.request_answered(&request.id);
    }

    pub fn reply_form(&mut self, form: &FormRequest, action: FormChoice) {
        let answer = self.conversation.form_answer(form);
        if !self.conversation.forms().iter().any(|item| item.id == form.id) {
            return;
        }
        if !self.send_interaction(
            &form.id,
            "patterm:agent:form",
            serde_json::json!({ "form_id": form.id, "answer": answer, "action": action }),
        ) {
            return;
        }
        self.request_answered(&form.id);
    }

    /// Submit a form, or say which required field is still empty.
    pub fn submit_form(&mut self, form: &FormRequest) {
        let missing = form.fields.iter().find(|field| {
            if !field.required || !self.conversation.field_visible(form, field) {
                return false;
            }
            let key = field_key(&form.id, &field.key);
            match field.kind {
                FormFieldType::Boolean => false,
                FormFieldType::Multiselect => {
                    self.conversation.answers.get(&key).is_none_or(|chosen| chosen.is_empty())
                }
                _ => {
                    self.conversation.custom_text(&key).is_empty()
                        && self
                            .conversation
                            .answers
                            .get(&key)
                            .is_none_or(|chosen| chosen.is_empty())
                }
            }
        });
        if let Some(field) = missing {
            let name = field.title.clone().unwrap_or_else(|| field.key.clone());
            self.conversation
                .form_errors
                .insert(form.id.clone(), format!("{name} is required."));
            return;
        }
        let invalid = form.fields.iter().find(|field| {
            let typed = self.conversation.custom_text(&field_key(&form.id, &field.key));
            matches!(field.kind, FormFieldType::Number | FormFieldType::Integer)
                && self.conversation.field_visible(form, field)
                && !typed.is_empty()
                && parse_number(field, typed).is_none()
        });
        if let Some(field) = invalid {
            let name = field.title.clone().unwrap_or_else(|| field.key.clone());
            let wanted = if field.kind == FormFieldType::Integer {
                "a whole number"
            } else {
                "a number"
            };
            self.conversation
                .form_errors
                .insert(form.id.clone(), format!("{name} must be {wanted}."));
            return;
        }
        self.conversation.form_errors.remove(&form.id);
        self.reply_form(form, FormChoice::Accept);
    }

    pub fn answer_close_request(&mut self, decision: CloseRequestDecision) {
        let feedback = self.conversation.close_feedback.text.trim().to_owned();
        let mut arguments = serde_json::json!({ "decision": decision });
        if decision == CloseRequestDecision::KeepOpen && !feedback.is_empty() {
            arguments["feedback"] = Value::String(feedback);
        }
        if !self.send_interaction("close", "patterm:agent:close-answer", arguments) {
            return;
        }
        if let Some(session_id) = self.selected_session_id.clone()
            && let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id)
        {
            session.close_request = None;
        }
        self.conversation.close_feedback = TextEdit::new("");
    }

    /// `DELETE` an agent process route, when live.
    fn process_delete(&self, id: String, suffix: &str) -> bool {
        if self.conn != ConnState::Live {
            return false;
        }
        let (Some(net), Some(proc_id)) = (&self.net, self.active_agent_process_id()) else {
            return false;
        };
        net.send(NetCommand::HttpDelete {
            id,
            path: format!("/api/processes/{}{suffix}", url_encode_component(proc_id)),
        });
        true
    }

    /// Wake a snoozed agent (`useSnooze.unsnooze`: `DELETE /api/processes/{id}/snooze`).
    pub fn wake_agent(&mut self) {
        if !self.can_change() {
            return;
        }
        self.process_delete("agent_unsnooze".into(), "/snooze");
        if let Some(session_id) = self.selected_session_id.clone()
            && let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id)
        {
            session.snooze = None;
        }
    }

    /// Dismiss the reminder a woken agent came back with (`useSnooze.dismissReminder`:
    /// `DELETE /api/processes/{id}/snooze/reminder`). The agent stays awake.
    pub fn dismiss_snooze_reminder(&mut self) {
        if !self.can_change() {
            return;
        }
        self.process_delete("agent_dismiss_reminder".into(), "/snooze/reminder");
        if let Some(session_id) = self.selected_session_id.clone()
            && let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id)
            && let Some(snooze) = &mut session.snooze
        {
            snooze.reminder = None;
            if snooze.snoozed_at.is_none() {
                session.snooze = None;
            }
        }
    }

    /// The agent's process has stopped (Vue `ended`).
    /// A sandbox that is actively provisioning accepts prompts immediately (`DeliveryOutcome::Held`)
    /// and is never treated as ended.
    pub fn conversation_ended(&self) -> bool {
        if self.active_session_is_provisioning_sandbox() {
            return false;
        }
        self.active_session().is_some_and(|s| session_ended(&s.status))
    }

    /// This client may write to the agent (Vue `controlling`).
    pub fn conversation_controlling(&self) -> bool {
        self.can_mutate()
            && self.conversation.missing_peer.is_none()
            && !self.conversation.observing
    }

    /// Take control of the agent from another client.
    pub fn take_control(&mut self) {
        if !self.can_change() {
            return;
        }
        if self.conn == ConnState::Demo {
            self.conversation.observing = false;
        } else if self.conn == ConnState::Live
            && let (Some(net), Some(process)) = (&self.net, self.active_agent_process_id())
        {
            net.send(NetCommand::Rpc {
                id: format!("agent_claim:{}", self.conversation.subscription),
                tool: "patterm:terminal:take-control".into(),
                arguments: serde_json::json!({"process_id":process}),
            });
        }
    }

    /// Resume an agent's conversation in a new process (`agentWrite('restart')`). The server
    /// refuses one that is responding unless `force`, which the person must have confirmed.
    /// A stopped sandboxed agent goes through sandbox resume. The server routes a forced restart
    /// to the sandbox itself (never local fallback).
    pub fn restart_agent(&mut self, force: bool) {
        if self.conversation.restarting || !self.can_change() {
            return;
        }
        if let Some(info) = self.active_conversation_sandbox().filter(|_| !force) {
            if !info.can_resume {
                return;
            }
            self.conversation.recovery_error = None;
            self.conversation.restarting = true;
            self.sandbox_resume(&info.sandbox_id);
            return;
        }
        self.conversation.recovery_error = None;
        let project_id = self.active_session().map(|s| s.project_id.clone());
        let origin = self.selected_session_id.clone().unwrap_or_default();
        let sent = self.agent_rpc(
            format!("agent_restart:{origin}"),
            "patterm:agent:restart",
            serde_json::json!({ "project_id": project_id, "force": force }),
        );
        if sent {
            self.conversation.restarting = true;
        } else if let Some(session_id) = self.selected_session_id.clone() {
            // Demo: there is no host to restart, so the agent comes back locally.
            if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                session.status = "running".into();
            }
        }
    }

    /// Whether the composer is in goal mode for the agent on screen.
    pub fn goal_mode(&self) -> bool {
        self.conversation.goal_mode
            && self.conversation.goal_mode_session.is_some()
            && self.conversation.goal_mode_session == self.selected_session_id
    }

    /// Whether the agent takes native goals (Vue `goalSupport`). Offline, the demo agent does.
    pub fn goals_supported(&self) -> bool {
        self.conn != ConnState::Live
            || self
                .conversation
                .snapshot
                .as_ref()
                .is_some_and(|snap| snap.controls.goals.is_some())
    }

    /// Whether the composer offers the goal toggle: the agent takes goals and has none open.
    pub fn can_start_goal(&self) -> bool {
        self.goals_supported()
            && (self.goal_mode()
                || self.conversation.goal().is_none_or(|goal| goal.status == GoalStatus::Complete))
    }

    /// `toggleGoalMode`.
    pub fn toggle_goal_mode(&mut self) {
        if self.goal_mode() {
            self.leave_goal_mode();
        } else {
            self.enter_goal_mode();
        }
    }

    /// `enterGoalMode`: the message draft waits while the editor holds the goal.
    pub fn enter_goal_mode(&mut self) {
        if self.goal_mode() {
            return;
        }
        self.composer.finish_composition();
        self.conversation.goal_stash =
            Some(std::mem::replace(&mut self.composer, TextEdit::new("")));
        self.conversation.goal_mode = true;
        self.conversation.goal_mode_session = self.selected_session_id.clone();
        self.conversation.goal_open = false;
        self.conversation.mention_active = 0;
        self.conversation.slash_active = 0;
    }

    /// `leaveGoalMode`: the stashed message draft comes back.
    pub fn leave_goal_mode(&mut self) {
        if !self.goal_mode() {
            return;
        }
        self.conversation.goal_mode = false;
        self.conversation.goal_mode_session = None;
        self.composer = self.conversation.goal_stash.take().unwrap_or_else(|| TextEdit::new(""));
    }

    /// Escape leaves goal mode once no menu wants it (`IntegratedComposer.vue:556`).
    pub fn handle_composer_goal_key(&mut self, ev: &KeyEvent) -> bool {
        let plain =
            !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd && !ev.mods.logo && !ev.mods.shift;
        if ev.key == Key::Escape && plain && self.goal_mode() {
            self.leave_goal_mode();
            return true;
        }
        false
    }

    /// `submitGoal`: the editor's plain text becomes the agent's goal. Offline it is set
    /// locally, as the demo agent would answer.
    pub fn submit_goal(&mut self) {
        let objective = self.composer.text.trim().to_owned();
        if objective.is_empty() || !self.conversation_controlling() || self.conversation_ended() {
            return;
        }
        let sent = self.agent_rpc(
            "agent_goal:set".into(),
            "patterm:agent:goal",
            serde_json::json!({ "action": "set", "objective": objective }),
        );
        if !sent && let Some(snapshot) = &mut self.conversation.snapshot {
            snapshot.goal = Some(Goal {
                objective,
                status: GoalStatus::Active,
                rounds: None,
                max_rounds: None,
                reason: None,
                tokens_used: None,
                token_budget: None,
                time_used_seconds: None,
                updated_at: None,
            });
        }
        self.leave_goal_mode();
    }

    /// Pause, resume or clear the agent's goal (`IntegratedGoalChip` actions).
    pub fn goal_action(&mut self, action: &str) {
        if !self.can_change() {
            return;
        }
        self.conversation.goal_open = false;
        self.agent_rpc(
            "agent_goal".into(),
            "patterm:agent:goal",
            serde_json::json!({ "action": action }),
        );
        if let Some(snapshot) = &mut self.conversation.snapshot {
            match action {
                "clear" => snapshot.goal = None,
                "pause" => {
                    if let Some(goal) = &mut snapshot.goal {
                        goal.status = GoalStatus::Paused;
                    }
                }
                "resume" => {
                    if let Some(goal) = &mut snapshot.goal {
                        goal.status = GoalStatus::Active;
                    }
                }
                _ => {}
            }
        }
    }

    /// Read a fresh snapshot, so a prompt whose delivery is in doubt shows where it landed.
    pub fn refresh_conversation(&mut self) {
        if let (Some(net), Some(proc_id), true) = (
            self.net.clone(),
            self.active_agent_process_id().map(str::to_owned),
            self.conn == ConnState::Live,
        ) {
            if self.conversation.reading {
                self.conversation.refresh_again = true;
                return;
            }
            self.conversation.reading = true;
            self.conversation_read = self.conversation_read.wrapping_add(1);
            net.send(NetCommand::HttpGet {
                id: format!("conv:{}:{proc_id}", self.conversation_read),
                path: format!("/api/agents/{}/conversation", url_encode_component(&proc_id)),
            });
        }
    }

    pub(super) fn finish_conversation_read(&mut self) {
        let again = std::mem::take(&mut self.conversation.refresh_again);
        for batch in std::mem::take(&mut self.conversation.buffered) {
            self.apply_conversation_events(batch);
        }
        if again && !self.conversation.reading {
            self.refresh_conversation();
        }
    }

    /// Reading a thread again is harmless, so a failed read is retried and only shown once
    /// three have failed. Waking a sleeping agent starts its CLI, so that waits for the user.
    pub(super) fn conversation_read_failed(&mut self, error: String) {
        let ui = &mut self.conversation;
        if ui.restart_wake == RestartWake::Requested {
            ui.read_failures = 0;
        } else {
            ui.read_failures = ui.read_failures.saturating_add(1);
            if ui.read_failures < 3 {
                return;
            }
        }
        self.conversation_loading = false;
        self.conversation_error = Some(error);
    }

    pub(super) fn conversation_read_poll(&mut self, now: f64, tx: &mut Tx) {
        let ui = &mut self.conversation;
        if ui.read_failures == 0
            || ui.reading
            || ui.missing_peer.is_some()
            || self.conn != ConnState::Live
            || self.tab != super::Tab::Conversation
            || self.workbench_missing()
            || self.passive_library()
        {
            return;
        }
        let ui = &mut self.conversation;
        let delay = f64::from(1_u32 << (ui.read_failures - 1).min(5));
        let at = *ui.read_retry_at.get_or_insert(now + delay);
        if now < at {
            tx.wake_after(std::time::Duration::from_secs_f64(at - now));
            return;
        }
        ui.read_retry_at = None;
        let Some(process) = self.active_agent_process_id().map(str::to_owned) else {
            return;
        };
        if self.subscribed_agent_process.as_ref() == Some(&process) {
            self.refresh_conversation();
        } else if let Some(net) = self.net.clone() {
            self.fetch_and_subscribe_agent(net, &process);
        }
    }

    /// Check the delivery record as well as the transcript.
    pub fn reconcile_delivery(&mut self) {
        if let Some(proc_id) = self.active_agent_process_id() {
            self.check_unconfirmed(proc_id);
        }
        self.refresh_conversation();
    }

    fn check_unconfirmed(&self, proc_id: &str) {
        for (mid, error) in &self.conversation.optimistic {
            if error.as_deref().is_some_and(send_unconfirmed) {
                self.request_delivery(proc_id, mid);
            }
        }
    }

    fn request_delivery(&self, proc_id: &str, mid: &str) {
        let Some(net) = &self.net else { return };
        net.send(NetCommand::HttpGet {
            id: format!("delivery:{mid}"),
            path: format!(
                "/api/agents/{}/delivery?message_id={}",
                url_encode_component(proc_id),
                url_encode_component(mid)
            ),
        });
    }

    /// The agent has a prompt. Its row stays in the open thread until the server lists it.
    pub(super) fn accept_delivery(&mut self, mid: &str) {
        if self.conversation.optimistic.contains_key(mid) {
            self.conversation.accepted.insert(mid.to_owned());
        }
        self.confirm_delivery(mid);
    }

    pub(super) fn confirm_delivery(&mut self, mid: &str) {
        self.settle_figure_answer(mid, true);
        let Some((ui, _)) = self.outgoing_owner(mid) else {
            return;
        };
        ui.optimistic.remove(mid);
        ui.sent_attachments.remove(mid);
        if ui.uncertain.as_ref().is_some_and(|u| u.message_id == mid) {
            ui.uncertain = None;
        }
    }

    /// Delivery uncertain → Dismiss, for a command only: the owner checked the transcript
    /// and keeps the draft without resending. A prompt's echo or delivery record settles it.
    pub fn dismiss_uncertain_command(&mut self) {
        if self
            .conversation
            .uncertain
            .as_ref()
            .is_some_and(|uncertain| uncertain.command.is_some())
        {
            self.conversation.uncertain = None;
        }
    }

    /// Delivery uncertain → Send again: a new message, which can run the prompt twice.
    pub fn send_uncertain_again(&mut self) {
        if !self.can_change() || !self.conversation_controlling() {
            return;
        }
        let Some(uncertain) = self.conversation.uncertain.take() else {
            return;
        };
        // Repeating a command is the owner's explicit choice, under a new token.
        if let Some((name, text)) = uncertain.command {
            self.send_native_command(name, text, uncertain.text);
            return;
        }
        let attachments = self
            .conversation
            .sent_attachments
            .remove(&uncertain.message_id)
            .unwrap_or_else(|| Value::Array(Vec::new()));
        self.conversation.optimistic.remove(&uncertain.message_id);
        self.messages.retain(|row| row.id != uncertain.message_id);
        self.push_prompt(&uncertain.text, attachments);
    }

    /// A held prompt whose delivery is unconfirmed: reread the snapshot to see where it is.
    pub fn check_queue_delivery(&mut self, message_id: &str) {
        if let Some(proc_id) = self.active_agent_process_id() {
            self.request_delivery(proc_id, message_id);
        }
        self.conversation.responding.insert(format!("queue:{message_id}"));
        self.refresh_conversation();
        if self.conn != ConnState::Live {
            self.conversation.responding.remove(&format!("queue:{message_id}"));
        }
    }

    pub fn open_task(&mut self, task_id: &str) {
        let listed_native = self.active_session().is_some_and(|session| {
            session
                .native_agents
                .iter()
                .any(|task| task.id == task_id && task.native_agent.is_some())
        });
        if listed_native
            && let Some(session_id) = self.active_session().map(|session| session.id.clone())
        {
            self.open_native_agent(&session_id, task_id);
            return;
        }
        self.task_drawer_open(task_id);
    }

    pub fn close_task(&mut self) {
        self.conversation.task_open = None;
        self.conversation.native_agent = None;
        self.conversation.task_drawer = Default::default();
    }

    pub fn update_queue(&mut self, message_id: &str, action: QueueAction) {
        if !self.can_change() {
            return;
        }
        self.agent_rpc(
            format!("agent_queue:{message_id}"),
            "patterm:agent:queue",
            serde_json::json!({ "message_id": message_id, "action": action }),
        );
        if let Some(snapshot) = &mut self.conversation.snapshot {
            match action {
                QueueAction::Cancel => {
                    snapshot.queue.retain(|q| q.id != message_id);
                    self.conversation.discard_copy(message_id);
                }
                QueueAction::Steer => {
                    if let Some(entry) = snapshot.queue.iter_mut().find(|q| q.id == message_id) {
                        entry.delivery = QueueDelivery::Steer;
                    }
                }
            }
        }
    }

    /// Whether a queued prompt can be taken back or dismissed (Vue `canCancel`).
    pub fn can_change_queued(&self, message_id: &str) -> bool {
        self.conversation_controlling()
            && !self.conversation_ended()
            && !self.conversation.taking_back(message_id)
    }

    /// Whether an undelivered prompt can go again (Vue `canRetry`).
    pub fn can_resend_queued(&self, message_id: &str) -> bool {
        self.can_change_queued(message_id) && !self.prompt_pending()
    }

    /// Take a queued prompt back to the composer. Text only: its files stay with the
    /// cancelled prompt.
    pub fn edit_queued(&mut self, message_id: &str) {
        if self.can_change_queued(message_id) {
            self.take_back(message_id, QueueThen::Edit);
        }
    }

    /// Send a prompt that never reached the agent again, under a new id so the agent cannot
    /// get it twice. The flagged copy is dismissed first.
    pub fn resend_queued(&mut self, message_id: &str) {
        if self.can_resend_queued(message_id) {
            self.take_back(message_id, QueueThen::Resend);
        }
    }

    /// Dismiss a prompt that never reached the agent.
    pub fn dismiss_queued(&mut self, message_id: &str) {
        if self.can_change_queued(message_id) {
            self.update_queue(message_id, QueueAction::Cancel);
            self.messages.retain(|row| row.id != message_id);
        }
    }

    /// Cancel a queued prompt, then act on its text once the agent has given it up.
    fn take_back(&mut self, message_id: &str, then: fn(String) -> QueueThen) {
        if !self.can_change() {
            return;
        }
        let Some(text) = self.conversation.queued(message_id).map(|item| item.text.clone()) else {
            return;
        };
        self.conversation.queue_then.insert(message_id.to_owned(), then(text));
        if !self.agent_rpc(
            format!("agent_queue:{message_id}"),
            "patterm:agent:queue",
            serde_json::json!({ "message_id": message_id, "action": QueueAction::Cancel }),
        ) {
            // Demo mode has no agent to ask.
            self.on_agent_queue_reply(message_id, true);
        }
    }

    /// The agent answered a queue change. A refused one leaves the prompt in the queue.
    pub(crate) fn on_agent_queue_reply(&mut self, message_id: &str, ok: bool) {
        let Some(then) = self.conversation.queue_then.remove(message_id) else {
            // The owner has since opened another thread: the text waits in this one's draft.
            let draft = self.drafts.values_mut().find(|d| d.ui.queue_then.contains_key(message_id));
            if let Some(draft) = draft
                && let Some(QueueThen::Edit(text) | QueueThen::Resend(text)) =
                    draft.ui.queue_then.remove(message_id)
                && ok
            {
                let editor = draft.ui.goal_stash.as_mut().unwrap_or(&mut draft.editor);
                append_draft(editor, &text);
            }
            return;
        };
        if !ok {
            return;
        }
        if let Some(snapshot) = &mut self.conversation.snapshot {
            snapshot.queue.retain(|item| item.id != message_id);
        }
        self.conversation.discard_copy(message_id);
        self.messages.retain(|row| row.id != message_id);
        match then {
            QueueThen::Edit(text) => {
                self.composer.finish_composition();
                let editor = self.conversation.goal_stash.as_mut().unwrap_or(&mut self.composer);
                append_draft(editor, &text);
                self.ensure_mention_host_data();
            }
            QueueThen::Resend(text) => {
                self.push_prompt(&text, Value::Array(Vec::new()));
            }
        }
        self.refresh_conversation();
    }

    pub fn stop_task(&mut self, task_id: &str) {
        if !self.can_change() {
            return;
        }
        if self.conversation.native_agent.is_some() {
            self.interrupt_native_agent(task_id);
            return;
        }
        self.agent_rpc(
            format!("agent_task_stop:{task_id}"),
            "patterm:agent:task-stop",
            serde_json::json!({ "task_id": task_id }),
        );
        if let Some(snapshot) = &mut self.conversation.snapshot
            && let Some(task) = snapshot.tasks.iter_mut().find(|t| t.id == task_id)
        {
            task.status = TaskStatus::Stopped;
            task.stoppable = false;
        }
    }

    pub fn configure_selector(&mut self, selector: &str, value: &str) {
        if !self.can_change() {
            return;
        }
        self.agent_rpc(
            format!("agent_configure:{selector}"),
            "patterm:agent:configure",
            serde_json::json!({ "selector": selector, "value": value }),
        );
        if let Some(snapshot) = &mut self.conversation.snapshot
            && let Some(control) = snapshot.controls.selectors.iter_mut().find(|s| s.id == selector)
        {
            control.value = value.to_owned();
        }
        self.conversation.close_all_pickers();
    }

    pub(super) fn unsubscribe_agent(&mut self) {
        if self.conn == ConnState::Live
            && let Some(previous) = self.subscribed_agent_process.take()
            && let Some(net) = &self.net
        {
            net.send(NetCommand::Rpc {
                id: format!("agent_unsub:{previous}"),
                tool: "patterm:agent:subscribe".into(),
                arguments: serde_json::json!({"process_id":previous, "subscribed":false}),
            });
        }
    }

    pub(crate) fn fetch_and_subscribe_agent(&mut self, net: NetClient, proc_id: &str) {
        if self.workbench_missing() || self.passive_library() {
            return;
        }
        if self.subscribed_agent_process.as_deref() == Some(proc_id) {
            if self.conversation.restart_wake == RestartWake::Deferred
                && self.tab == super::Tab::Conversation
                && !self.conversation.reading
            {
                self.subscribe_window(net, proc_id, true);
            }
            return;
        }
        #[cfg(target_arch = "wasm32")]
        self.restore_tab_preview(proc_id);
        #[cfg(target_os = "android")]
        self.read_cached_thread(proc_id);
        self.check_unconfirmed(proc_id);
        self.unsubscribe_agent();
        self.subscribed_agent_process = Some(proc_id.to_owned());
        if self
            .conversation
            .snapshot_owner
            .as_deref()
            .is_some_and(|owner| owner != proc_id)
        {
            // The session now runs another process, such as after a restart while offline.
            // Its old transcript and revision must not gate or seed the new one.
            let ui = &mut self.conversation;
            ui.snapshot = None;
            ui.snapshot_owner = None;
            ui.epoch = None;
            ui.older = OlderRows::default();
            ui.accepted.clear();
            ui.queued_copies.clear();
            ui.queued_rows.clear();
            self.messages.retain(|row| ui.optimistic.contains_key(&row.id));
        }
        self.conversation.control_seen = false;
        self.conversation.observing = true;
        self.conversation.reset_read();
        self.subscribe_window(net, proc_id, false);
    }

    fn subscribe_window(&mut self, net: NetClient, proc_id: &str, wake: bool) {
        // Keep the existing subscription, control and buffered events during a wake.
        // A fresh serial fences off late replies from the passive read.
        self.conversation_loading = true;
        if self.conversation.read_failures == 0 {
            self.conversation_error = None;
        }
        let sync = self.wire.token(proc_id);
        self.conversation_read = self.conversation_read.wrapping_add(1);
        let ui = &mut self.conversation;
        ui.subscription = format!("{}:{proc_id}", self.conversation_read);
        ui.restart_wake = if wake {
            RestartWake::Requested
        } else {
            RestartWake::None
        };
        ui.reading = true;
        net.send(NetCommand::Rpc {
            id: format!("agent_sub:{}", ui.subscription),
            tool: "patterm:agent:subscribe".into(),
            arguments: serde_json::json!({
                "process_id": proc_id,
                "subscribed": true,
                "snapshot": wake,
                "sync": sync,
                "text_deltas": true,
            }),
        });
    }

    /// The server restores a hibernated process after restart with an empty
    /// epoch and no saved window (Agents::restore_hibernated). Keep ordinary
    /// reads passive, including paired deltas, and wake only a visible thread.
    /// `wake_error` is why a requested wake failed, when the server says.
    pub(super) fn receive_window(
        &mut self,
        conv: AgentConversation,
        wake_error: Option<String>,
        tx: &mut Tx,
    ) {
        if conv.epoch.is_empty()
            && conv.snapshot.revision == 0
            && conv.snapshot.messages.is_empty()
            && conv.snapshot.history_cursor.is_none()
            && self.subscribed_agent_process.as_ref() == Some(&conv.process_id)
        {
            if self.conversation.restart_wake == RestartWake::Requested {
                self.conversation_loading = false;
                self.conversation_error = Some(wake_error.unwrap_or_else(|| {
                    "Could not wake this thread. Switch threads and come back to try again.".into()
                }));
            } else if self.tab == super::Tab::Conversation
                && !self.passive_library()
                && let Some(net) = self.net.clone()
            {
                self.subscribe_window(net, &conv.process_id, true);
                return;
            } else {
                self.conversation.restart_wake = RestartWake::Deferred;
                self.conversation_loading = false;
            }
        } else {
            self.conversation.restart_wake = RestartWake::None;
            self.land_first_window(&conv.snapshot.messages, tx);
            self.apply_conversation(conv);
        }
        self.finish_conversation_read();
    }

    /// A thread's first live window draws at once. One that continues the saved tail on screen
    /// keeps those rows in place and lets only the newer ones grow in below.
    pub(super) fn land_first_window(&self, window: &[Message], tx: &mut rune::Tx) {
        let continues = self
            .transcript_rows()
            .last()
            .is_some_and(|saved| window.iter().any(|m| m.id == saved.id));
        if self.messages.is_empty() && !continues {
            tx.instant();
        }
    }

    /// Rows on screen from before the start of `window`, which holds only the end of a long
    /// thread. They join the earlier pages, so a thread that moved on loses nothing in view.
    fn rows_before(&self, window: &Snapshot) -> Vec<ChatRow> {
        let shown = self.transcript_rows();
        let Some(first) = window.messages.first().filter(|_| window.history_cursor.is_some())
        else {
            return Vec::new();
        };
        let start = shown.iter().position(|row| row.id == first.id).unwrap_or(0);
        shown[..start]
            .iter()
            .filter(|row| {
                !self.conversation.is_local(&row.id) && self.conversation.queued(&row.id).is_none()
            })
            .cloned()
            .collect()
    }

    pub(crate) fn apply_conversation(&mut self, conv: AgentConversation) {
        if self.active_agent_process_id() != Some(&conv.process_id) {
            return;
        }
        if self.conversation.epoch.as_ref() == Some(&conv.epoch)
            && self
                .conversation
                .snapshot
                .as_ref()
                .is_some_and(|s| s.revision > conv.snapshot.revision)
        {
            // The newer window already on screen is the answer this read was for.
            self.conversation_loading = false;
            return;
        }
        #[cfg(target_arch = "wasm32")]
        self.save_current_preview(&conv);
        let slid = self.rows_before(&conv.snapshot);
        let from_saved = self.messages.is_empty() && !slid.is_empty();
        self.conversation.task_output = conv.capabilities.as_ref().map(|c| c.features.task_output);
        if conv.placement.is_some() {
            self.conversation.placement = conv.placement;
        }
        if let Some(ws) = conv.sandbox {
            let fetch_git = self.conn == ConnState::Live
                && ws.source_kind == patterm_protocol::sandboxes::SandboxSourceKind::GitBundle
                && !self.sandboxes.git_statuses.contains_key(&ws.id)
                && !self.sandboxes.git_loading.contains(&ws.id);
            let git_id = ws.id.clone();
            let git_host = ws.host.clone();
            self.conversation.placement = Some(SessionPlacement::Sandbox);
            self.conversation.sandbox = Some(Box::new(ws.clone()));
            self.adopt_sandbox_workspace(ws);
            if fetch_git {
                self.sandbox_git_fetch(&git_id, git_host.as_deref());
            }
        }
        let older = &mut self.conversation.older;
        if self.conversation.epoch.as_ref() != Some(&conv.epoch) {
            *older = OlderRows::default();
        }
        if self.conversation.epoch.as_ref().is_some_and(|epoch| *epoch != conv.epoch) {
            // A restarted agent lists what it still has.
            self.conversation.accepted.clear();
        }
        if !older.loaded {
            if older.cursor != conv.snapshot.history_cursor {
                older.pending = None;
            }
            older.cursor = conv.snapshot.history_cursor.clone();
        }
        let auto_splice_handoff = !older.loaded
            && older.pending.is_none()
            && older.cursor.as_deref().is_some_and(|c| c.starts_with("handoff:"));
        older.rows.extend(slid);
        if !older.rows.is_empty() {
            let ids: HashSet<_> =
                conv.snapshot.messages.iter().map(|row| row.id.as_str()).collect();
            older.rows.retain(|row| !ids.contains(row.id.as_str()));
        }
        self.conversation.snapshot_owner = Some(conv.process_id);
        self.conversation.epoch = Some(conv.epoch);
        self.conversation_loading = false;
        self.conversation_error = None;
        self.conversation.read_failures = 0;
        self.conversation.read_retry_at = None;
        self.conversation.responding.clear();
        self.conversation.restarting = false;
        self.conversation_status = conv.snapshot.status;

        // A native row that carries one of our client ids replaces its optimistic row.
        let native_client_ids: HashSet<String> = conv
            .snapshot
            .messages
            .iter()
            .filter_map(|m| m.client_message_id.clone())
            .collect();
        let mut local = std::mem::take(&mut self.conversation.queued_copies);
        local.append(&mut self.messages);
        local.retain(|row| {
            self.conversation.is_local(&row.id) && !native_client_ids.contains(&row.id)
        });
        for id in &native_client_ids {
            self.confirm_delivery(id);
        }
        // A queue entry proves the agent has the prompt.
        for item in &conv.snapshot.queue {
            self.accept_delivery(queued_client_id(&item.id));
        }
        let (queued_copies, pending_rows): (Vec<_>, Vec<_>) = local.into_iter().partition(|row| {
            conv.snapshot.queue.iter().any(|item| queued_client_id(&item.id) == row.id)
        });
        self.conversation
            .accepted
            .retain(|id| queued_copies.iter().chain(&pending_rows).any(|row| &row.id == id));
        self.conversation.queued_copies = queued_copies;

        self.conversation.notifies =
            conv.snapshot.messages.iter().filter_map(notify_request).collect();

        self.messages = window_rows(
            &conv.snapshot.messages,
            conv.snapshot.status == DeliveryStatus::Working,
        );
        self.place_queue(&conv.snapshot.queue);
        // Prompts the harness hasn't echoed yet stay visible, accepted, pending or failed.
        self.messages.extend(pending_rows);
        self.hide_agy_timer_tails();

        self.conversation.snapshot = Some(conv.snapshot);
        self.conversation.streamed.clear();
        if from_saved || auto_splice_handoff {
            // Swap the saved copy's rows for the server's, or auto-splice a handoff predecessor.
            self.load_older_rows();
        }
        #[cfg(target_os = "android")]
        self.mark_checkpoint();
    }

    /// Prompts in the agent's own queue follow the transcript; one that left it without
    /// reaching the agent keeps its place there, flagged. Patterm's held prompts keep their
    /// own list above the composer.
    fn place_queue(&mut self, queue: &[QueuedMessage]) {
        self.conversation.queued_rows.clear();
        for item in queue {
            let native = self.messages.iter().position(|row| row.id == item.id);
            if item.delivery == QueueDelivery::Undelivered && native.is_some() {
                continue;
            }
            let row = native.map(|at| self.messages.remove(at)).unwrap_or_else(|| {
                let client = queued_client_id(&item.id);
                let copy =
                    self.conversation.queued_copies.iter().find(|row| row.id == client).cloned();
                ChatRow {
                    id: item.id.clone(),
                    created_at: item.created_at.clone(),
                    ..copy.unwrap_or_else(|| ChatRow {
                        role: Role::User,
                        kind: MessageKind::Text,
                        text: item.text.clone(),
                        ..ChatRow::default()
                    })
                }
            });
            match item.delivery {
                QueueDelivery::Queue | QueueDelivery::Steer => {
                    self.conversation.queued_rows.push(row);
                }
                QueueDelivery::Undelivered => {
                    let at = item.created_at.as_ref().and_then(|created| {
                        self.messages
                            .iter()
                            .position(|row| row.created_at.as_ref().is_some_and(|at| at > created))
                    });
                    self.messages.insert(at.unwrap_or(self.messages.len()), row);
                }
                QueueDelivery::Held | QueueDelivery::Unconfirmed => {}
            }
        }
    }

    pub(crate) fn apply_conversation_events(&mut self, events: ConversationEvents) {
        if self.active_agent_process_id() != Some(&events.process_id) {
            return;
        }
        if self.conversation.reading {
            if self.conversation.buffered.len() < 128 {
                self.conversation.buffered.push(events);
            } else {
                self.conversation.refresh_again = true;
            }
            return;
        }
        if events.resync
            || self.conversation.epoch.as_ref().is_some_and(|epoch| *epoch != events.epoch)
        {
            self.refresh_conversation();
            return;
        }
        let mut needs_snapshot = false;
        for ev in events.events {
            if matches!(ev.change, Change::Reconnecting) {
                continue;
            }
            if matches!(ev.change, Change::Pending | Change::Tasks { .. }) {
                needs_snapshot = true;
            }
            if let Some(snapshot) = &mut self.conversation.snapshot {
                if ev.revision <= snapshot.revision {
                    continue;
                }
                needs_snapshot |= ev.revision > snapshot.revision.saturating_add(1);
                snapshot.revision = ev.revision;
            }
            match ev.change {
                Change::Replace { message } => {
                    // The native echo of an optimistically sent prompt replaces it.
                    if let Some(client_id) = message.client_message_id.clone() {
                        needs_snapshot |= self
                            .conversation
                            .queued(&client_id)
                            .is_some_and(|entry| entry.delivery == QueueDelivery::Unconfirmed);
                        self.messages.retain(|r| r.id != client_id);
                        self.confirm_delivery(&client_id);
                        self.conversation.accepted.remove(&client_id);
                        self.conversation.queued_copies.retain(|r| r.id != client_id);
                    }
                    self.conversation.track_notify(&message);
                    let row = chat_row_from_message(*message, false);
                    self.conversation.streamed.insert(row.id.clone());
                    let ui = &mut self.conversation;
                    if let Some(queued) = ui.queued_rows.iter_mut().find(|r| r.id == row.id) {
                        // The next snapshot says whether it has left the queue.
                        *queued = row;
                        needs_snapshot = true;
                    } else if let Some(existing) = self.messages.iter_mut().find(|r| r.id == row.id)
                    {
                        *existing = row;
                    } else {
                        self.messages.push(row);
                    }
                }
                Change::Append {
                    id,
                    delta,
                    message_kind,
                    parent_id,
                } => {
                    if let Some(existing) = self.messages.iter_mut().find(|r| r.id == id) {
                        existing.text.push_str(&delta);
                        existing.streaming = true;
                        self.conversation.streamed.insert(id);
                    } else if let Some(kind) = message_kind
                        .filter(|kind| matches!(kind, MessageKind::Text | MessageKind::Reasoning))
                    {
                        self.conversation.streamed.insert(id.clone());
                        self.messages.push(ChatRow {
                            id,
                            role: Role::Assistant,
                            kind,
                            text: delta,
                            streaming: true,
                            parent_id,
                            ..ChatRow::default()
                        });
                    } else {
                        // An untyped delta for a row outside the shown window, such as
                        // tool output from a long-running command older than the tail,
                        // must not become assistant prose. Read the authoritative window
                        // so the row keeps its own kind.
                        needs_snapshot = true;
                    }
                }
                Change::Status { status, detail } => {
                    self.conversation_status = status;
                    if let Some(snapshot) = &mut self.conversation.snapshot {
                        snapshot.status = status;
                        snapshot.status_detail = detail;
                    }
                    if !matches!(status, DeliveryStatus::Working) {
                        for m in &mut self.messages {
                            m.streaming = false;
                        }
                    }
                }
                Change::Pending | Change::Tasks { .. } => needs_snapshot = true,
                _ => {}
            }
        }
        self.hide_agy_timer_tails();
        #[cfg(target_os = "android")]
        self.mark_checkpoint();

        // Pending requests, the queue, the goal and tasks changed: read a fresh snapshot.
        if needs_snapshot {
            self.refresh_conversation();
        }
    }
}

impl AppState {
    /// Hides stray Antigravity timer prompt tails (`groupTranscriptMessages` with a provider).
    fn hide_agy_timer_tails(&mut self) {
        let provider = self.active_session().map(|s| s.harness.clone());
        let ui = &self.conversation;
        super::chat_row::hide_agy_timer_tails(&mut self.messages, provider.as_deref(), |row| {
            !ui.optimistic.contains_key(&row.id)
        });
    }
}

fn chat_row_from_message(m: Message, streaming: bool) -> ChatRow {
    super::chat_row::from_message(m, streaming)
}

// ---------------------------------------------------------------------------
// Offline fixtures
// ---------------------------------------------------------------------------

impl ConversationUiState {
    /// A snapshot with one of every interactive surface, for offline visual checks.
    pub fn demo_interactive() -> Self {
        let snapshot = Snapshot {
            revision: 412,
            status: DeliveryStatus::Permission,
            status_detail: Some("Waiting for approval to run the test suite".into()),
            messages: Vec::new(),
            history_cursor: None,
            permissions: vec![Permission {
                id: "perm_demo_1".into(),
                action: "Run the UI crate's tests".into(),
                tool_kind: Some("RunCommand".into()),
                resources: vec!["ui/Cargo.toml".into(), "ui/crates/patterm-ui".into()],
                once: Some(true),
                always: Some(true),
                always_label: Some("Always allow cargo test".into()),
                once_label: None,
                reject_label: None,
                detail: Some(
                    "The agent wants to run the UI crate's tests before it reports back.".into(),
                ),
                command: Some("mbx test --manifest-path ui/Cargo.toml".into()),
                cwd: Some("~/Dev/patterm-desktop/.worktrees/rune-w1-conversation".into()),
                patch: None,
                plan: Some(
                    "Run the workspace tests, then summarise any failures for the parent.".into(),
                ),
                feedback: Some(true),
                auto_reason: None,
            }],
            questions: vec![QuestionRequest {
                id: "q_demo_1".into(),
                questions: vec![
                    Question {
                        key: "target".into(),
                        question: "Which build should the parity pass target first?".into(),
                        header: Some("Target".into()),
                        options: vec![
                            QuestionOption {
                                label: "Desktop".into(),
                                description: Some("The native Linux window at 1280×800.".into()),
                            },
                            QuestionOption {
                                label: "Browser".into(),
                                description: Some("The WASM bundle behind the dev proxy.".into()),
                            },
                        ],
                        multiple: false,
                        custom: true,
                        optional: Some(false),
                    },
                    Question {
                        key: "scope".into(),
                        question: "Which surfaces should the conversation pass cover?".into(),
                        header: Some("Scope".into()),
                        options: vec![
                            QuestionOption {
                                label: "Composer & cards".into(),
                                description: Some(
                                    "Prompt cards, queue shelf and usage meter.".into(),
                                ),
                            },
                            QuestionOption {
                                label: "Transcript".into(),
                                description: Some(
                                    "Tool groups, streaming rows and copy buttons.".into(),
                                ),
                            },
                            QuestionOption {
                                label: "Mobile".into(),
                                description: Some(
                                    "Phone composer and bottom-sheet pickers.".into(),
                                ),
                            },
                        ],
                        multiple: true,
                        custom: true,
                        optional: Some(false),
                    },
                ],
            }],
            forms: vec![FormRequest {
                id: "form_demo_1".into(),
                title: "Connect the parity server".into(),
                detail: Some(
                    "The agent found a local MCP server that offers parity fixtures.".into(),
                ),
                declinable: Some(true),
                fields: vec![
                    FormField {
                        key: "endpoint".into(),
                        kind: FormFieldType::String,
                        title: Some("Endpoint".into()),
                        description: Some("The server's base URL.".into()),
                        required: true,
                        options: Vec::new(),
                        custom: false,
                        placeholder: Some("http://127.0.0.1:8790".into()),
                        format: None,
                        minimum: None,
                        maximum: None,
                        min_items: None,
                        max_items: None,
                        default_value: None,
                        when: Vec::new(),
                        url: None,
                    },
                    FormField {
                        key: "stream".into(),
                        kind: FormFieldType::Boolean,
                        title: Some("Stream events".into()),
                        description: Some("Keep the socket open after the first snapshot.".into()),
                        required: false,
                        options: Vec::new(),
                        custom: false,
                        placeholder: None,
                        format: None,
                        minimum: None,
                        maximum: None,
                        min_items: None,
                        max_items: None,
                        default_value: None,
                        when: Vec::new(),
                        url: None,
                    },
                    FormField {
                        key: "channels".into(),
                        kind: FormFieldType::Multiselect,
                        title: Some("Channels".into()),
                        description: None,
                        required: false,
                        options: vec![
                            FormOption {
                                value: "snapshots".into(),
                                label: "Snapshots".into(),
                                description: None,
                            },
                            FormOption {
                                value: "events".into(),
                                label: "Events".into(),
                                description: None,
                            },
                            FormOption {
                                value: "diffs".into(),
                                label: "Diffs".into(),
                                description: None,
                            },
                        ],
                        custom: false,
                        placeholder: None,
                        format: None,
                        minimum: None,
                        maximum: None,
                        min_items: None,
                        max_items: None,
                        default_value: None,
                        when: Vec::new(),
                        url: None,
                    },
                ],
            }],
            usage: Some(Usage {
                context_tokens: Some(84_200),
                context_window: Some(200_000),
                input_tokens: Some(120_480),
                output_tokens: Some(18_930),
                cost_usd: Some(0.42),
                limits: vec![UsageLimit {
                    label: "5-hour".into(),
                    used_percent: 62.0,
                    resets_at: None,
                    observed_at: None,
                }],
                last_model_activity_at: Some("2026-12-08T17:02:11Z".into()),
            }),
            tasks: vec![
                Task {
                    native_agent: None,
                    id: "task_demo_1".into(),
                    label: "Review composer parity".into(),
                    kind: Some("subagent".into()),
                    status: TaskStatus::Running,
                    detail: Some("Reading IntegratedComposer.vue".into()),
                    stoppable: true,
                    stops_all: false,
                },
                Task {
                    native_agent: None,
                    id: "task_demo_2".into(),
                    label: "mbx check --target wasm32".into(),
                    kind: Some("local_bash".into()),
                    status: TaskStatus::Running,
                    detail: Some("Compiling patterm-ui".into()),
                    stoppable: true,
                    stops_all: true,
                },
                Task {
                    native_agent: None,
                    id: "task_demo_3".into(),
                    label: "Demo fixture sweep".into(),
                    kind: Some("workflow".into()),
                    status: TaskStatus::Completed,
                    detail: Some("All scenes render".into()),
                    stoppable: false,
                    stops_all: false,
                },
            ],
            queue: vec![
                QueuedMessage {
                    id: "queued_demo_1".into(),
                    text: "Also check the phone composer at 390×844.".into(),
                    delivery: QueueDelivery::Queue,
                    reason: None,
                    error: None,
                    created_at: Some("2026-12-08T17:03:04Z".into()),
                    files: 1,
                },
                QueuedMessage {
                    id: "queued_demo_2".into(),
                    text: "Run the full workspace checks once the cards land.".into(),
                    delivery: QueueDelivery::Held,
                    reason: Some("compact".into()),
                    error: None,
                    created_at: Some("2026-12-08T17:03:41Z".into()),
                    files: 0,
                },
                QueuedMessage {
                    id: "queued_demo_3".into(),
                    text: "Then post the parity screenshots to the PR.".into(),
                    delivery: QueueDelivery::Unconfirmed,
                    reason: None,
                    error: Some("The socket closed before the agent answered.".into()),
                    created_at: Some("2026-12-08T17:04:02Z".into()),
                    files: 0,
                },
            ],
            goal: Some(Goal {
                objective: "Ship Wave 1 conversation parity".into(),
                status: GoalStatus::Active,
                rounds: Some(2),
                max_rounds: Some(8),
                reason: None,
                tokens_used: Some(84_200),
                token_budget: Some(200_000),
                time_used_seconds: Some(1_920),
                updated_at: None,
            }),
            controls: Controls {
                selectors: demo_selectors(),
                commands: demo_commands(),
                revision: Some("7".into()),
                goals: None,
            },
            last_turn_boundary_at: None,
            mcp_failures: Vec::new(),
            history_unavailable: None,
            auto_managed: None,
            auto_reviewing: None,
            auto_approved: Vec::new(),
        };

        Self {
            snapshot: Some(snapshot),
            task_shelf_open: false,
            ..Self::default()
        }
    }

    /// Approval and question cards, as the agent waits on the owner.
    pub fn demo_prompts() -> Self {
        let mut state = Self::demo_interactive();
        if let Some(snapshot) = &mut state.snapshot {
            snapshot.forms.clear();
            snapshot.queue.clear();
            snapshot.tasks.clear();
            snapshot.goal = None;
        }
        // Show the second step: the target is answered, two surfaces are checked.
        state.answers.insert(answer_key("q_demo_1", "target"), vec!["Desktop".into()]);
        state.question_step.insert("q_demo_1".into(), 1);
        state.answers.insert(
            answer_key("q_demo_1", "scope"),
            vec!["Composer & cards".into(), "Transcript".into()],
        );
        state
    }

    /// Close request, snooze, queued prompts and background tasks.
    pub fn demo_shell() -> Self {
        let mut state = Self::demo_interactive();
        if let Some(snapshot) = &mut state.snapshot {
            snapshot.permissions.clear();
            snapshot.questions.clear();
            snapshot.forms.clear();
            snapshot.status = DeliveryStatus::Idle;
            snapshot.status_detail = None;
        }
        state
    }

    /// The elicitation form on its own.
    pub fn demo_form() -> Self {
        let mut state = Self::demo_interactive();
        if let Some(snapshot) = &mut state.snapshot {
            snapshot.permissions.clear();
            snapshot.questions.clear();
            snapshot.queue.clear();
            snapshot.tasks.clear();
            snapshot.status = DeliveryStatus::Question;
            snapshot.status_detail = Some("Waiting for the form to be answered".into());
        }
        state
            .drafts
            .insert("form_demo_1:endpoint".into(), TextEdit::new("http://127.0.0.1:8790"));
        state.answers.insert("form_demo_1:stream".into(), vec!["true".into()]);
        state.answers.insert(
            "form_demo_1:channels".into(),
            vec!["snapshots".into(), "events".into()],
        );
        state
    }

    /// A working turn with a failed optimistic send, for the Stop and Retry states.
    pub fn demo_working() -> Self {
        let mut state = Self::demo_interactive();
        if let Some(snapshot) = &mut state.snapshot {
            snapshot.status = DeliveryStatus::Working;
            snapshot.status_detail = Some("Writing the conversation cards".into());
            snapshot.permissions.clear();
            snapshot.questions.clear();
            snapshot.forms.clear();
            snapshot.queue.clear();
        }
        state
    }
}

impl ConversationUiState {
    /// Composer attachments in every chip state (Penpot Page 05): ready image, uploading,
    /// failed upload with retry, and a file stored on another machine.
    pub fn demo_attachments() -> Vec<ComposerAttachment> {
        let chip = |id: &str, name: &str, size: Option<u64>, status: AttachmentStatus| {
            ComposerAttachment {
                id: id.into(),
                name: name.into(),
                mime: attachment_mime(name),
                size,
                status,
                path: Some(format!("/uploads/demo/{name}")),
                route: None,
                upload_token: 0,
                file: None,
                thumbnail: None,
            }
        };
        vec![
            chip("att_demo_1", "screenshot.png", Some(253_952), AttachmentStatus::Ready),
            chip("att_demo_2", "design-notes.pdf", None, AttachmentStatus::Uploading),
            chip(
                "att_demo_3",
                "trace.zip",
                Some(26_214_400),
                AttachmentStatus::Error(ATTACHMENT_TOO_LARGE.into()),
            ),
            ComposerAttachment {
                route: Some("workstation:process_9".into()),
                ..chip("att_demo_4", "diagram.png", Some(81_920), AttachmentStatus::Ready)
            },
        ]
    }

    /// `notify_user` requests: a normal one and an urgent one routed to the parent agent.
    pub fn demo_notifies() -> Vec<NotifyRequest> {
        vec![
            NotifyRequest {
                id: "notify_demo_1".into(),
                title: "Review is ready".into(),
                message: "Three findings, all minor. The branch can merge once CI passes.".into(),
                urgent: false,
                routed_to_parent: false,
                created_at: Some("2026-12-10T09:41:00Z".into()),
            },
            NotifyRequest {
                id: "notify_demo_2".into(),
                title: "Need the staging password".into(),
                message: "The deploy step asks for a password that is not in the secrets store."
                    .into(),
                urgent: true,
                routed_to_parent: true,
                created_at: Some("2026-12-10T11:02:00Z".into()),
            },
        ]
    }

    /// Notify cards above an idle composer.
    pub fn demo_notify() -> Self {
        let mut state = Self::demo_shell();
        if let Some(snapshot) = &mut state.snapshot {
            snapshot.queue.clear();
            snapshot.tasks.clear();
            snapshot.goal = None;
        }
        state.notifies = Self::demo_notifies();
        state
    }

    /// The phone settings drawer: a long model list, a reasoning slider with a Default
    /// level, and a short mode list.
    pub fn demo_drawer() -> Self {
        let mut state = Self::demo_shell();
        if let Some(snapshot) = &mut state.snapshot {
            snapshot.queue.clear();
            snapshot.tasks.clear();
            snapshot.goal = None;
            snapshot.controls.selectors = vec![
                ControlSelector {
                    id: "model".into(),
                    label: "Model".into(),
                    value: "claude-opus-5.5".into(),
                    options: [
                        ("claude-opus-5.5", "Claude Opus 5.5", "Anthropic"),
                        ("claude-sonnet-5.5", "Claude Sonnet 5.5", "Anthropic"),
                        ("claude-haiku-5.5", "Claude Haiku 5.5", "Anthropic"),
                        ("gpt-6.2-astra", "GPT-6.2 Astra", "OpenAI"),
                        ("gpt-6.2-sol", "GPT-6.2 Sol", "OpenAI"),
                        ("grok-4.7", "Grok 4.7", "OpenCode Go"),
                        ("muse-ember-1.1", "Muse Ember 1.1 Free", "OpenCode"),
                        ("subq-savant-1.4", "SubQ Savant 1.4 Free", "OpenCode Go"),
                    ]
                    .into_iter()
                    .map(|(value, label, provider)| ControlOption {
                        value: value.into(),
                        label: label.into(),
                        description: Some(provider.into()),
                    })
                    .collect(),
                },
                ControlSelector {
                    id: "reasoning".into(),
                    label: "Reasoning".into(),
                    value: "high".into(),
                    options: [
                        ("default", "Default (Medium)"),
                        ("low", "Low"),
                        ("medium", "Medium"),
                        ("high", "High"),
                        ("xhigh", "XHigh"),
                        ("max", "Max"),
                    ]
                    .into_iter()
                    .map(|(value, label)| ControlOption {
                        value: value.into(),
                        label: label.into(),
                        description: None,
                    })
                    .collect(),
                },
                ControlSelector {
                    id: "mode".into(),
                    label: "Mode".into(),
                    value: "code".into(),
                    options: [("ask", "Ask"), ("code", "Code"), ("plan", "Plan")]
                        .into_iter()
                        .map(|(value, label)| ControlOption {
                            value: value.into(),
                            label: label.into(),
                            description: None,
                        })
                        .collect(),
                },
            ];
        }
        state.drawer.open = true;
        state
    }
}

/// Patterm's own commands (`agentConversation.ts` `PATTERM_COMMANDS`). They run in the
/// client and never reach the agent.
pub const PATTERM_COMMANDS: [(&str, &str); 4] = [
    ("new", "Start a new conversation with the same agent"),
    ("resume", "Resume a previous conversation"),
    (
        "restart",
        "Restart the agent and resume this conversation, picking up MCP and settings changes",
    ),
    ("handoff", "Hand off this conversation to another agent or model"),
];

/// What a stopped agent offers (`IntegratedConversation.vue` `composerControls`).
pub const ENDED_COMMANDS: [(&str, &str); 3] = [
    ("restart", "Resume this conversation in a new process"),
    ("resume", "Resume a saved conversation"),
    ("handoff", "Hand off this conversation to another agent or model"),
];

pub fn is_patterm_command(name: &str) -> bool {
    PATTERM_COMMANDS.iter().any(|(own, _)| *own == name)
}

/// A failed command whose reply does not say the agent refused it, so it is held as
/// uncertain rather than offered to Enter again:
/// - this client's socket was lost (`Connection lost…`);
/// - a server fault, shown only as "Server Error", such as a harness host that timed
///   out after the command was written, here or on a paired host;
/// - a paired host did not answer in time (`PeerError::message`), or its link closed, which
///   reads `Connection lost…` too, or "The link closed." from an older server.
///
/// A refusal (a 4xx message, a busy agent, a host that is not connected) stays a
/// refusal: nothing reached the agent, so the draft can be edited and sent.
pub fn command_failure_ambiguous(error: &str) -> bool {
    error.starts_with("Connection lost")
        || error == "Server Error"
        || error == "The link closed."
        || error.ends_with(" did not answer in time.")
        || error.starts_with("The agent may have received this")
}

/// Whether a message marked with `error` may still have reached its agent.
pub fn send_unconfirmed(error: &str) -> bool {
    error == "Delivery uncertain" || command_failure_ambiguous(error)
}

/// `isOpenCodeVersionMismatch` (`OpenCodeServiceErrors.ts`).
pub fn is_opencode_version_mismatch(message: &str) -> bool {
    message.contains("OpenCode server version mismatch")
}

/// `conversationFailure`: the recovery block's title and detail for a failure.
pub fn conversation_failure(message: &str) -> (&'static str, &'static str) {
    if is_opencode_version_mismatch(message) {
        return (
            "OpenCode needs a server update",
            "The installed CLI and shared server versions differ. Your conversation is saved. Wait for other OpenCode turns to finish and try again, or explicitly restart the shared server below.",
        );
    }
    let lower = message.to_lowercase();
    if lower.contains("cloudflare")
        && (lower.contains("403") || lower.contains("attention required"))
    {
        return (
            "Cloudflare blocked the provider request",
            "The provider did not accept the request. This does not necessarily mean your login expired. You can try your message again, or restart the agent to reconnect. Restarting cannot bypass Cloudflare.",
        );
    }
    (
        "The agent could not complete this action",
        "Your conversation is still here. Check the details below before trying again.",
    )
}

/// The harness's demo slash commands.
pub fn demo_commands() -> Vec<NativeCommand> {
    [
        ("compact", "Summarise the conversation to free context"),
        ("compact-history", "Compact older turns only"),
        ("clear", "Start a fresh conversation"),
        ("context", "Show what fills the context window"),
        ("cost", "Show this session's token usage and cost"),
        ("init", "Write an AGENTS.md for this repository"),
        ("review", "Review the current branch"),
        ("model", "Switch the model"),
    ]
    .into_iter()
    .map(|(name, description)| NativeCommand {
        name: name.into(),
        description: Some(description.into()),
    })
    .collect()
}

/// The composer's demo selectors: a model picker and a reasoning picker.
pub fn demo_selectors() -> Vec<ControlSelector> {
    vec![
        ControlSelector {
            id: "model".into(),
            label: "Model".into(),
            value: "gpt-5.4".into(),
            options: ["gpt-5.4", "gpt-5.4-mini", "claude-opus-4-6", "sonnet"]
                .into_iter()
                .map(|value| ControlOption {
                    value: value.into(),
                    label: value.into(),
                    description: None,
                })
                .collect(),
        },
        ControlSelector {
            id: "reasoning".into(),
            label: "Reasoning".into(),
            value: "medium".into(),
            options: ["low", "medium", "high"]
                .into_iter()
                .map(|value| ControlOption {
                    value: value.into(),
                    label: format!("{} effort", capitalised(value)),
                    description: None,
                })
                .collect(),
        },
    ]
}

pub(crate) fn capitalised(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------------------
// Slash commands (`IntegratedComposer.vue` `slashQuery` / `rankCommands`)
// ---------------------------------------------------------------------------

impl ConversationUiState {
    /// The harness's native slash commands.
    pub fn commands(&self) -> &[NativeCommand] {
        self.snapshot
            .as_ref()
            .map(|s| s.controls.commands.as_slice())
            .unwrap_or_default()
    }
}

/// Ranks exact names first, then prefixes, then matches at a word boundary, then any
/// substring. Shorter names win ties; an empty query keeps the provider order.
pub fn rank_commands(commands: &[NativeCommand], query: &str) -> Vec<NativeCommand> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return commands.to_vec();
    }
    let rank = |name: &str| -> Option<u8> {
        if name == needle {
            return Some(0);
        }
        if name.starts_with(&needle) {
            return Some(1);
        }
        let index = name.find(&needle)?;
        let boundary = name[..index].chars().last().is_some_and(|ch| !ch.is_ascii_alphanumeric());
        Some(if boundary { 2 } else { 3 })
    };
    let mut ranked: Vec<(u8, usize, usize, &NativeCommand)> = commands
        .iter()
        .enumerate()
        .filter_map(|(order, command)| {
            let name = command.name.to_lowercase();
            rank(&name).map(|r| (r, name.len(), order, command))
        })
        .collect();
    ranked.sort_by_key(|(r, len, order, _)| (*r, *len, *order));
    ranked.into_iter().map(|(_, _, _, c)| c.clone()).collect()
}

impl AppState {
    /// The `/query` when the whole draft is one leading slash token (`^/([^\s]*)$`).
    pub fn composer_slash_query(&self) -> Option<String> {
        let rest = self.composer.text.strip_prefix('/')?;
        (!rest.chars().any(char::is_whitespace)).then(|| rest.to_lowercase())
    }

    /// The slash query while the command menu should show: the harness has commands and
    /// the owner has not dismissed this query with Escape.
    pub fn active_slash_query(&self) -> Option<String> {
        // A goal is plain text, without mentions or commands. Agents without commands
        // send `/text` as a prompt.
        if self.goal_mode() || self.composer_commands().is_empty() {
            return None;
        }
        let query = self.composer_slash_query()?;
        (self.conversation.slash_dismissed_query.as_deref() != Some(query.as_str()))
            .then_some(query)
    }

    pub fn slash_candidates(&self) -> Vec<NativeCommand> {
        match self.active_slash_query() {
            Some(query) => rank_commands(&self.composer_commands(), &query),
            None => Vec::new(),
        }
    }

    /// `chooseCommand`. Native commands complete in the draft as `/name ` with the caret at
    /// its end, which also closes the menu, so arguments can follow. Patterm's own commands
    /// run at once and clear the draft. A stopped agent takes only `/restart` and `/resume`.
    pub fn complete_slash(&mut self, name: &str) {
        if self.conversation_ended()
            && (!self.can_restart_agent() || !matches!(name, "restart" | "resume" | "handoff"))
        {
            return;
        }
        if is_patterm_command(name) {
            // These send at once, so whatever holds Send holds them too.
            if !self.can_change() || self.prompt_pending() || !self.conversation_controlling() {
                return;
            }
            self.composer = TextEdit::new("");
            self.conversation.slash_active = 0;
            self.conversation.slash_dismissed_query = None;
            self.run_patterm_command(name, "");
            return;
        }
        // Edit in place (select all, then insert) so the field keeps focus and undo.
        self.composer.anchor = 0;
        self.composer.focus = self.composer.text.len();
        self.composer.insert(&format!("/{name} "));
        self.composer.anchor = self.composer.focus;
        self.conversation.slash_active = 0;
        self.conversation.slash_dismissed_query = None;
    }

    pub fn dismiss_slash(&mut self) {
        self.conversation.slash_dismissed_query = self.composer_slash_query();
        self.conversation.slash_active = 0;
    }

    /// Whether this agent can be resumed or restarted here (Vue `canRestart`).
    /// Destroyed, cancelled, or non-resumable sandboxes cannot restart locally.
    pub fn can_restart_agent(&self) -> bool {
        if let Some(info) = self.active_conversation_sandbox() {
            return info.can_resume
                && !matches!(
                    info.state,
                    SandboxState::Destroyed
                        | SandboxState::Destroying
                        | SandboxState::Cancelled
                        | SandboxState::Cancelling
                );
        }
        self.active_session().is_some()
    }

    /// The commands the composer offers (Vue `composerControls.commands`): Patterm's own
    /// first, then the harness's, which cannot shadow them. A stopped agent offers only
    /// `/restart` and `/resume`, and only when it can be resumed here.
    pub fn composer_commands(&self) -> Vec<NativeCommand> {
        if self.conversation_ended() {
            if !self.can_restart_agent() {
                return Vec::new();
            }
            return ENDED_COMMANDS
                .iter()
                .map(|(name, description)| NativeCommand {
                    name: (*name).into(),
                    description: Some((*description).into()),
                })
                .collect();
        }
        // Like `agentControls`, Patterm's commands arrive with the snapshot's controls.
        if self.conversation.snapshot.is_none() {
            return Vec::new();
        }
        PATTERM_COMMANDS
            .iter()
            .map(|(name, description)| NativeCommand {
                name: (*name).into(),
                description: Some((*description).into()),
            })
            .chain(
                self.conversation
                    .commands()
                    .iter()
                    .filter(|command| !is_patterm_command(&command.name))
                    .cloned(),
            )
            .collect()
    }

    /// `slashCommand`: the whole draft is `/name` or `/name arguments`, `name` is one of the
    /// composer's commands, and nothing is attached. Arguments keep their text exactly,
    /// newlines included. Anything else is a prompt.
    pub fn slash_command(&self, raw: &str) -> Option<(String, String)> {
        if !self.conversation.attachments.is_empty() {
            return None;
        }
        let rest = raw.strip_prefix('/')?;
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let name = &rest[..end];
        if name.is_empty() {
            return None;
        }
        let text = rest[end..].trim_start();
        self.composer_commands()
            .iter()
            .any(|command| command.name == name)
            .then(|| (name.to_owned(), text.to_owned()))
    }

    /// `runPattermCommand`: `/new`, `/restart`, `/resume`, and `/handoff` run in the client.
    pub fn run_patterm_command(&mut self, name: &str, text: &str) {
        if self.conversation_ended()
            && (!self.can_restart_agent() || !matches!(name, "restart" | "resume" | "handoff"))
        {
            return;
        }
        match name {
            "new" => self.start_new_session(),
            "restart" => self.restart_agent(false),
            "resume" => self.open_resume(text.trim()),
            "handoff" => self.open_handoff_active(),
            _ => {}
        }
    }

    /// `/new` (`startNewSession`): a fresh conversation with the same harness, model and
    /// directory. The server replaces this agent when it is idle.
    fn start_new_session(&mut self) {
        if self.conversation.starting_new {
            return;
        }
        let Some(project_id) = self.active_session().map(|s| s.project_id.clone()) else {
            return;
        };
        self.conversation.recovery_error = None;
        let origin = self.selected_session_id.clone().unwrap_or_default();
        if self.agent_rpc(
            format!("agent_new:{origin}"),
            "patterm:agent:new",
            serde_json::json!({ "project_id": project_id }),
        ) {
            self.conversation.starting_new = true;
        }
    }

    /// Whether a qualified host still names the permanent peer id captured when the
    /// request was made. A local host has no peer id.
    fn resume_peer_matches(&self, host: Option<&str>, peer_id: Option<&str>) -> bool {
        self.history_peer_matches(host, peer_id)
    }

    /// `/resume [query]`: the picker of this harness's resumable conversations in this
    /// project, on the agent's host.
    fn open_resume(&mut self, query: &str) {
        let Some(session) = self.active_session() else {
            return;
        };
        let (process_id, project_id, provider) = (
            session.process_id.clone(),
            session.project_id.clone(),
            session.harness.clone(),
        );
        let history_project = self.resume_history_project(&project_id, &process_id);
        let host = |id: &str| history_host_of(id).map(str::to_owned);
        // Never replace a tab on another host, or a local tab for a remote project.
        let replace_process_id = history_project
            .as_deref()
            .filter(|project| host(project) == host(&process_id))
            .map(|_| process_id.clone());
        let host = history_project.as_deref().and_then(host).or_else(|| host(&process_id));
        let peer_id = host.as_deref().and_then(|name| self.peers.get(name).cloned());
        let seq = self.conversation.next_resume_token();
        let mut query = TextEdit::new(query);
        query.set_selection(query.text.len(), query.text.len());
        self.conversation.resume = Some(ResumePicker {
            query,
            process_id,
            history_project,
            replace_process_id,
            provider,
            current_ended: self.conversation_ended(),
            seq,
            host,
            peer_id,
            ..ResumePicker::default()
        });
        let live = self.conn == ConnState::Live && self.net.is_some();
        let picker = self.conversation.resume.as_ref().expect("resume picker");
        if !live || picker.history_project.is_none() || !picker.searching() {
            self.resume_reload();
        } else if let Some(picker) = &mut self.conversation.resume {
            picker.search_pending = true;
            picker.search_due_at = None;
        }
    }

    /// `historyProjectId`: a qualified project reads its own host; a remote tab reads the
    /// project linked on its host; a local tab stays local.
    fn resume_history_project(&self, project_id: &str, process_id: &str) -> Option<String> {
        if project_id.contains(':') {
            return Some(project_id.to_owned());
        }
        let Some((host, _)) = process_id.split_once(':') else {
            return Some(project_id.to_owned());
        };
        self.held_workbench
            .as_ref()?
            .snapshot
            .projects
            .iter()
            .find(|pw| pw.project.project.id == project_id)?
            .project
            .remotes
            .iter()
            .find(|remote| remote.host == host)
            .map(|remote| remote.project_id.clone())
    }

    pub fn close_resume(&mut self) {
        self.conversation.resume = None;
    }

    /// The query changed: drop older reads, reset the highlight, and debounce a search.
    pub fn resume_query_changed(&mut self) {
        if self.conversation.resume.is_none() {
            return;
        }
        let token = self.conversation.next_resume_token();
        {
            let picker = self.conversation.resume.as_mut().expect("checked above");
            picker.highlighted = 0;
            picker.seq = token;
            picker.search_pending = false;
            picker.search_due_at = None;
        }
        let live = self.conn == ConnState::Live && self.net.is_some();
        let reload = {
            let picker = self.conversation.resume.as_ref().expect("checked above");
            !live || picker.history_project.is_none() || !picker.searching()
        };
        if reload {
            self.resume_reload();
        } else if let Some(picker) = &mut self.conversation.resume {
            picker.search_pending = true;
            picker.search_due_at = None;
        }
    }

    /// Debounce ticks for the picker's search field. Returns whether anything changed.
    pub(crate) fn resume_picker_poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some(picker) = self.conversation.resume.as_ref() else {
            return false;
        };
        let pending = picker.search_pending;
        let empty = picker.query.text.trim().is_empty();
        let due = picker.search_due_at;
        if !pending {
            return false;
        }
        if empty {
            if let Some(picker) = &mut self.conversation.resume {
                picker.search_pending = false;
                picker.search_due_at = None;
            }
            return false;
        }
        let at = match due {
            Some(at) => at,
            None => {
                let at = now + HISTORY_SEARCH_DEBOUNCE_SECS;
                if let Some(picker) = &mut self.conversation.resume {
                    picker.search_due_at = Some(at);
                }
                tx.wake_after(std::time::Duration::from_secs_f64(HISTORY_SEARCH_DEBOUNCE_SECS));
                return false;
            }
        };
        if now < at {
            tx.wake_after(std::time::Duration::from_secs_f64((at - now).max(0.01)));
            return false;
        }
        self.resume_reload();
        true
    }

    /// `reload`: recent conversations, or the server's search across the whole history.
    fn resume_reload(&mut self) {
        let Some(snapshot) = self.conversation.resume.as_ref() else {
            return;
        };
        let host = snapshot.host.clone();
        let peer_id = snapshot.peer_id.clone();
        let project = snapshot.history_project.clone();
        let provider = snapshot.provider.clone();
        let text = snapshot.query.text.trim().to_owned();
        let live = self.conn == ConnState::Live && self.net.is_some();
        let net = self.net.clone();
        let peer_ok = self.resume_peer_matches(host.as_deref(), peer_id.as_deref());
        let seq = self.conversation.next_resume_token();
        let Some(picker) = &mut self.conversation.resume else {
            return;
        };
        picker.seq = seq;
        picker.search_pending = false;
        picker.search_due_at = None;
        picker.error = None;
        if project.is_none() {
            picker.loading = false;
            picker.results.clear();
            picker.has_more = false;
            picker.error = Some(RESUME_UNLINKED_ERROR.into());
            return;
        }
        if !peer_ok {
            picker.loading = false;
            picker.results.clear();
            picker.has_more = false;
            picker.error = Some(RESUME_HOST_CHANGED.into());
            return;
        }
        let (Some(net), true) = (net, live) else {
            picker.loading = false;
            picker.results.clear();
            picker.has_more = false;
            picker.error = Some(RESUME_OFFLINE_ERROR.into());
            return;
        };
        let project = project.expect("checked above");
        picker.loading = true;
        let (id, path) = if text.is_empty() {
            (
                format!("resume_pick:{seq}:0"),
                HistoryRead::list(RESUME_PAGE, 0)
                    .provider(Some(&provider))
                    .resumable()
                    .list_path(&project),
            )
        } else {
            (
                format!("resume_pick:{seq}:search"),
                HistoryRead::search(RESUME_SEARCH_LIMIT)
                    .provider(Some(&provider))
                    .resumable()
                    .search_path(&project, &text),
            )
        };
        net.send(NetCommand::HttpGet { id, path });
    }

    /// `loadMore`: the next page of recent conversations. Search returns one page.
    pub fn resume_load_more(&mut self) {
        let Some(snapshot) = self.conversation.resume.as_ref() else {
            return;
        };
        if snapshot.searching() || !snapshot.has_more || snapshot.loading {
            return;
        }
        let host = snapshot.host.clone();
        let peer_id = snapshot.peer_id.clone();
        let project = snapshot.history_project.clone();
        let provider = snapshot.provider.clone();
        let live = self.conn == ConnState::Live && self.net.is_some();
        let net = self.net.clone();
        let peer_ok = self.resume_peer_matches(host.as_deref(), peer_id.as_deref());
        let seq = self.conversation.next_resume_token();
        let Some(picker) = &mut self.conversation.resume else {
            return;
        };
        let Some(project) = project else {
            picker.loading = false;
            picker.error = Some(RESUME_UNLINKED_ERROR.into());
            return;
        };
        if !peer_ok {
            picker.loading = false;
            picker.error = Some(RESUME_HOST_CHANGED.into());
            return;
        }
        let (Some(net), true) = (net, live) else {
            picker.loading = false;
            picker.error = Some(RESUME_OFFLINE_ERROR.into());
            return;
        };
        picker.seq = seq;
        picker.loading = true;
        picker.error = None;
        let offset = picker.next_offset;
        net.send(NetCommand::HttpGet {
            id: format!("resume_pick:{seq}:{offset}"),
            path: HistoryRead::list(RESUME_PAGE, offset)
                .provider(Some(&provider))
                .resumable()
                .list_path(&project),
        });
    }

    /// `move`: Up and Down wrap; nearing the end reads the next page.
    pub fn resume_move(&mut self, delta: isize) {
        let Some(picker) = &mut self.conversation.resume else {
            return;
        };
        let count = picker.visible().len();
        if count == 0 {
            return;
        }
        picker.highlighted =
            (picker.highlighted as isize + delta).rem_euclid(count as isize) as usize;
        if picker.highlighted + 3 >= count {
            self.resume_load_more();
        }
    }

    /// `resume`: continue the conversation as a live agent, replacing this tab when it is
    /// on the same host. Rust servers cannot read a stopped agent's native identity yet,
    /// so, like Vue against them, a stopped agent's own conversation resumes from history.
    pub fn resume_pick(&mut self, conversation_id: &str) {
        let live = self.conn == ConnState::Live && self.net.is_some();
        let controlling = self.conversation_controlling();
        let Some(picker) = self.conversation.resume.as_ref() else {
            return;
        };
        if picker.busy {
            return;
        }
        let host = picker.host.clone();
        let peer_id = picker.peer_id.clone();
        let project = picker.history_project.clone();
        let replace = picker.replace_process_id.clone();
        let peer_ok = self.resume_peer_matches(host.as_deref(), peer_id.as_deref());
        let Some(project) = project else {
            if let Some(picker) = &mut self.conversation.resume {
                picker.error = Some(RESUME_UNLINKED_ERROR.into());
            }
            return;
        };
        if !live {
            if let Some(picker) = &mut self.conversation.resume {
                picker.error = Some(RESUME_OFFLINE_ERROR.into());
            }
            return;
        }
        if !controlling {
            if let Some(picker) = &mut self.conversation.resume {
                picker.error = Some("Take control of this agent to resume a conversation.".into());
            }
            return;
        }
        if !peer_ok {
            if let Some(picker) = &mut self.conversation.resume {
                picker.error = Some(RESUME_HOST_CHANGED.into());
            }
            return;
        }
        let Some(selected) = self.selected_project_id.clone() else {
            if let Some(picker) = &mut self.conversation.resume {
                picker.error = Some("Select a project first.".into());
            }
            return;
        };
        let token = self.conversation.next_resume_token();
        let Some(picker) = &mut self.conversation.resume else {
            return;
        };
        picker.busy = true;
        picker.activation = Some(token);
        picker.error = None;
        let source = HistorySource {
            visible_project: selected,
            project,
            host,
            host_id: peer_id,
        };
        let sent = self.resume_submit_picker(source, conversation_id.to_owned(), token, replace);
        if !sent
            && let Some(picker) = self
                .conversation
                .resume
                .as_mut()
                .filter(|picker| picker.activation == Some(token))
        {
            picker.busy = false;
            picker.activation = None;
        }
    }

    /// Enter resumes the highlighted conversation.
    pub fn resume_pick_highlighted(&mut self) {
        let id = self.conversation.resume.as_ref().and_then(|picker| {
            picker.visible().get(picker.highlighted).map(|entry| entry.id.clone())
        });
        if let Some(id) = id {
            self.resume_pick(&id);
        }
    }

    fn on_resume_reply(&mut self, id: &str, ok: bool, result: Option<Value>, error: String) {
        let Some(rest) = id.strip_prefix("resume_pick:") else {
            return;
        };
        let Some((seq, offset)) = rest.split_once(':') else {
            return;
        };
        let Some(seq) = seq.parse::<u64>().ok() else {
            return;
        };
        let Some(picker) = self.conversation.resume.as_ref() else {
            return;
        };
        // A newer read, or a closed picker, supersedes this one.
        if picker.seq != seq {
            return;
        }
        let peer_ok = self.resume_peer_matches(picker.host.as_deref(), picker.peer_id.as_deref());
        let project = picker.history_project.clone().unwrap_or_default();
        let provider = picker.provider.clone();
        if !peer_ok {
            if let Some(picker) = &mut self.conversation.resume {
                picker.loading = false;
                picker.error = Some(RESUME_HOST_CHANGED.into());
            }
            return;
        }
        if let Some(picker) = &mut self.conversation.resume {
            picker.loading = false;
        }
        if !ok {
            if let Some(picker) = &mut self.conversation.resume {
                if offset != "search" && offset != "0" {
                    picker.error = Some(error);
                } else {
                    picker.results.clear();
                    picker.has_more = false;
                    picker.error = Some(error);
                }
            }
            return;
        }
        let Some(value) = result else {
            if let Some(picker) = &mut self.conversation.resume {
                picker.error = Some("Could not read the conversation list.".into());
            }
            return;
        };
        let Some(list) = HistoryList::parse(value) else {
            if let Some(picker) = &mut self.conversation.resume {
                picker.error = Some("Could not read the conversation list.".into());
            }
            return;
        };
        let selected = self.selected_project_id.clone();
        let received = list.len();
        let page: Vec<ResumeEntry> = list
            .into_iter()
            .filter(|entry| {
                self.resume_entry_ready(entry, selected.as_deref(), Some(&project), Some(&provider))
            })
            .collect();
        let Some(picker) = &mut self.conversation.resume else {
            return;
        };
        picker.error = None;
        match offset {
            "search" => {
                picker.results = page;
                picker.has_more = false;
            }
            "0" => {
                picker.next_offset = received;
                picker.has_more = received == RESUME_PAGE;
                picker.results = page;
            }
            _ => {
                picker.next_offset += received;
                picker.has_more = received == RESUME_PAGE;
                let known: HashSet<String> =
                    picker.results.iter().map(|entry| entry.id.clone()).collect();
                picker
                    .results
                    .extend(page.into_iter().filter(|entry| !known.contains(&entry.id)));
            }
        }
        let count = picker.visible().len();
        picker.highlighted = picker.highlighted.min(count.saturating_sub(1));
    }

    /// A native command goes to the harness as `patterm:agent:command`, never as a prompt.
    /// No transcript row appears; the draft stays until the agent accepts the command.
    fn send_native_command(&mut self, name: String, text: String, raw: String) {
        if self.conn == ConnState::Demo {
            // Offline there is no harness to run it.
            self.composer = TextEdit::new("");
            return;
        }
        self.conversation.recovery_error = None;
        let token = uuid::new_v4();
        if self.agent_rpc(
            format!("agent_command:{token}"),
            "patterm:agent:command",
            serde_json::json!({ "name": name, "text": text }),
        ) {
            self.conversation.command = Some(CommandSend {
                token,
                name,
                text,
                raw,
            });
        }
    }

    /// `/compact`, `/new` and `/restart` replies, and the OpenCode server restart.
    pub(crate) fn on_agent_workflow_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        // No reason at all says nothing about whether the agent took it.
        let unexplained = error.is_none();
        let error = error.unwrap_or_else(|| {
            if id.starts_with("resume_pick:") {
                "Could not load conversations.".into()
            } else {
                "The agent did not answer".into()
            }
        });
        if id.starts_with("resume_pick:") {
            self.on_resume_reply(id, ok, result, error);
            return;
        }
        if let Some(token) = id.strip_prefix("agent_command:") {
            // A host that could not confirm the command answers `delivery: uncertain`.
            let uncertain = result
                .as_ref()
                .filter(|value| value.get("delivery").and_then(Value::as_str) == Some("uncertain"))
                .map(|value| {
                    value
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("Delivery could not be confirmed.")
                        .to_owned()
                });
            match uncertain {
                Some(message) => self.on_command_reply(token, false, message, true),
                None => {
                    let ambiguous = !ok && (unexplained || command_failure_ambiguous(&error));
                    self.on_command_reply(token, ok, error, ambiguous)
                }
            }
            return;
        }
        let session_id = result
            .as_ref()
            .and_then(|value| value.get("session_id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(origin) = id.strip_prefix("agent_new:") {
            // Leaving the thread already reset its state; Vue's unmounted pane ignores it too.
            if self.selected_session_id.as_deref() != Some(origin) {
                return;
            }
            self.conversation.starting_new = false;
            if !ok {
                self.conversation.recovery_error = Some(error);
            } else if let Some(session) = session_id {
                self.open_launched(session);
            }
            return;
        }
        if let Some(origin) = id.strip_prefix("agent_restart") {
            let origin = origin.strip_prefix(':').unwrap_or_default();
            if self.selected_session_id.as_deref() != Some(origin) {
                return;
            }
            self.conversation.restarting = false;
            if ok {
                self.conversation.restart_needs_server = false;
                if let Some(session) = session_id {
                    self.open_launched(session);
                }
            } else {
                self.conversation.restart_needs_server = is_opencode_version_mismatch(&error);
                self.conversation.recovery_error = Some(error);
            }
            return;
        }
        if let Some(origin) = id.strip_prefix("opencode_restart:") {
            // Only the agent it was asked for restarts, not whichever is open now. The
            // server takes a restart only from the client with that agent open, so one
            // left behind waits for its own Resume button.
            if self.selected_session_id.as_deref() != Some(origin) {
                if ok {
                    let done = "OpenCode has restarted. Open the stopped agent to resume it.";
                    self.shell.feedback = Some((super::shell::Feedback::Notice(done.into()), None));
                } else {
                    self.action_failed(Some(error), "Could not restart OpenCode");
                }
                return;
            }
            self.conversation.restarting = false;
            if ok {
                self.restart_agent(false);
            } else {
                self.conversation.recovery_error = Some(error);
            }
        }
    }

    fn on_command_reply(&mut self, token: &str, ok: bool, error: String, uncertain: bool) {
        let here = self.conversation.command.as_ref().is_some_and(|command| command.token == token);
        let (ui, editor) = if here {
            (&mut self.conversation, &mut self.composer)
        } else {
            let Some(draft) = self.drafts.values_mut().find(|draft| {
                draft.ui.command.as_ref().is_some_and(|command| command.token == token)
            }) else {
                return;
            };
            (&mut draft.ui, &mut draft.editor)
        };
        let Some(command) = ui.command.take() else {
            return;
        };
        if ok {
            // `consumeDraft`: only the draft as sent is cleared, not newer typing.
            if ui.attachments.is_empty() && outgoing_text(editor) == command.raw {
                *editor = TextEdit::new("");
            }
            // Commands such as `/fast` change what the pickers show.
            if here {
                self.refresh_conversation();
            }
            return;
        }
        // A lost reply may follow acceptance: never resend it, let the owner decide.
        if uncertain {
            ui.uncertain = Some(command.uncertain(error));
        } else if here {
            ui.restart_needs_server = is_opencode_version_mismatch(&error);
            ui.recovery_error = Some(error);
        }
    }

    /// `onLaunched`: open the agent a `/new` or a restart started.
    pub(super) fn open_launched(&mut self, session: String) {
        if self.selected_session_id.as_deref() == Some(session.as_str()) {
            return;
        }
        self.switch_session(Some(session));
        self.tab = super::types::Tab::Conversation;
    }

    /// `recoverOpenCode`: restart this machine's shared OpenCode server, then resume. A
    /// paired host's server is restarted on that host, never from here.
    pub fn recover_opencode(&mut self) {
        if self.conversation.restarting
            || !self.conversation.restart_needs_server
            || !self.can_restart_agent()
            || !self.agent_is_local()
            || !self.can_change()
        {
            return;
        }
        let (Some(net), Some(session)) = (&self.net, &self.selected_session_id) else {
            return;
        };
        net.send(NetCommand::HttpPost {
            id: format!("opencode_restart:{session}"),
            path: "/api/harnesses/opencode/restart".into(),
            body: None,
        });
        self.conversation.recovery_error = None;
        self.conversation.restarting = true;
    }

    /// The agent runs on this machine, not a paired host (`host:process`).
    pub fn agent_is_local(&self) -> bool {
        self.active_agent_process_id().is_some_and(|process| !process.contains(':'))
    }

    /// `TextArea::on_key_preview` for the `/` menu: Up/Down, Tab/Enter complete, Escape closes.
    pub fn handle_composer_slash_key(&mut self, ev: &KeyEvent) -> bool {
        if self.active_slash_query().is_none() {
            return false;
        }
        let entries = self.slash_candidates();
        let active = self.conversation.slash_active.min(entries.len().saturating_sub(1));
        let no_mods =
            !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd && !ev.mods.logo && !ev.mods.shift;
        if ev.key == Key::Tab && no_mods {
            let Some(entry) = entries.get(active) else {
                return false;
            };
            let name = entry.name.clone();
            self.complete_slash(&name);
            return true;
        }
        match NavPolicy::search_list(false).decode(ev, 6) {
            Some(NavAction::Escape) => {
                self.dismiss_slash();
                true
            }
            Some(NavAction::Move { step, .. }) => {
                if let Some(next) = step.target(Some(active), entries.len(), true) {
                    self.conversation.slash_active = next;
                    true
                } else {
                    false
                }
            }
            Some(NavAction::Activate) => {
                let Some(entry) = entries.get(active) else {
                    return false;
                };
                let name = entry.name.clone();
                self.complete_slash(&name);
                true
            }
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Attachments (`POST /api/upload?name=&process_id=`)
// ---------------------------------------------------------------------------

/// The server separately checks whether the file can be included inline.
pub fn attachment_too_large(size: Option<u64>) -> bool {
    size.is_some_and(|bytes| bytes > MAX_ATTACHMENT_BYTES)
}

pub const MAX_ATTACHMENT_BYTES: u64 = 256 * 1024 * 1024;
pub const ATTACHMENT_TOO_LARGE: &str = "Files must be at most 256 MiB, or 10 MiB for images";

/// Even a tiny upload can wait behind a large batch. Allow the server's
/// 45-minute queue and transfer budget, two minutes for a paired finish
/// and a minute for the reply. The server still times out idle bodies.
pub const UPLOAD_TIMEOUT_MS: u64 = (45 + 2 + 1) * 60_000;

/// The reason in a refused request's JSON body: the Rust server's `message` or the
/// TypeScript server's `error`.
pub fn http_error_message(body: &str) -> Option<String> {
    let value = serde_json::from_str::<Value>(body).ok()?;
    ["message", "error"]
        .iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::to_owned)
}

/// The videos the server takes, which go to agents as their path.
pub fn is_video_mime(mime: &str) -> bool {
    matches!(mime, "video/mp4" | "video/quicktime" | "video/webm")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachmentStatus {
    Uploading,
    Ready,
    Error(String),
}

#[derive(Clone, Debug)]
pub struct ComposerAttachment {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: Option<u64>,
    pub status: AttachmentStatus,
    /// Where the server stored it, once uploaded.
    pub path: Option<String>,
    /// The agent process the upload was stored for.
    pub route: Option<String>,
    /// The latest upload request started for this attachment; replies for a superseded route
    /// or retry are dropped.
    pub upload_token: u64,
    /// Kept so a failed upload can be retried.
    pub file: Option<crate::net::UploadFile>,
    /// A small bounded local preview decoded once when the attachment was added. It belongs to
    /// this attachment/draft and needs no network request.
    pub thumbnail: Option<rune::Image>,
}

impl ComposerAttachment {
    pub fn image(&self) -> bool {
        self.mime.starts_with("image/")
    }

    /// Stored for an agent other than the one this composer talks to, such as one on a
    /// paired host: it cannot be sent from here.
    pub fn remote(&self, active_process: Option<&str>) -> bool {
        self.route.as_deref().is_some_and(|route| Some(route) != active_process)
    }

    /// The chip's 10px subtitle.
    pub fn subtitle(&self, remote: bool) -> String {
        if remote {
            return "On another machine: choose its project or attach again".into();
        }
        match &self.status {
            AttachmentStatus::Uploading => "Uploading…".into(),
            AttachmentStatus::Error(error) => error.clone(),
            AttachmentStatus::Ready => {
                let size = self.size.map(format_bytes).unwrap_or_else(|| "Ready".into());
                if is_video_mime(&self.mime)
                    || self.size.is_some_and(|bytes| bytes > 10 * 1024 * 1024)
                    || self.mime == "application/zip"
                    || self.name.to_ascii_lowercase().ends_with(".zip")
                {
                    format!("{size} · agent gets its file path")
                } else {
                    size
                }
            }
        }
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KiB", (bytes as f64 / 1024.0).round() as u64)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// A MIME type from the file name, for the send payload (`MIME_BY_EXTENSION`). Any file
/// can be attached. The server checks its content before deciding how to deliver it.
pub fn attachment_mime(name: &str) -> String {
    // `fileExtension`: a leading dot (`.env`) is not an extension.
    let ext = match name.rfind('.') {
        Some(index) if index > 0 => name[index + 1..].to_ascii_lowercase(),
        _ => String::new(),
    };
    match ext.as_str() {
        "gif" => "image/gif",
        "jpeg" | "jpg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "json" => "application/json",
        "markdown" | "md" => "text/markdown",
        "pdf" => "application/pdf",
        "toml" => "application/toml",
        // Sent to agents as their text; the server checks each really is one.
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "odt" => "application/vnd.oasis.opendocument.text",
        "rtf" => "application/rtf",
        // Sent to agents as their path, as no harness takes video inline.
        "m4v" | "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "zip" => "application/zip",
        "yaml" | "yml" => "application/yaml",
        _ => "application/octet-stream",
    }
    .to_owned()
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum UploadOwner {
    Bot(String),
    Launch(String),
}

/// The draft a file picker was opened for. Attachments and picker errors are ignored if the
/// composer, project, thread, bot or agent route changes while the picker is open.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AttachmentPickerScope {
    epoch: u64,
    tab: super::Tab,
    owner: Option<UploadOwner>,
    session: Option<String>,
    project: Option<String>,
    route: Option<String>,
}

fn picker_unavailable_error() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "File picker unavailable. Check xdg-desktop-portal."
    }
    #[cfg(not(target_os = "linux"))]
    {
        "File picker unavailable. Try again."
    }
}

fn picker_generic_error() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "Couldn't open the file picker. Check your desktop portal."
    }
    #[cfg(not(target_os = "linux"))]
    {
        "Couldn't open the file picker. Try again."
    }
}

/// A safe, actionable message for a file picker failure. Provider details may include local
/// paths or D-Bus addresses, so never show the raw error.
pub fn attachment_picker_error(message: &str) -> &'static str {
    let error = message.to_ascii_lowercase();
    if error.contains("already open") {
        "A file picker is already open. Finish or close it first."
    } else if error.contains("native-file-dialog") || error.contains("not supported") {
        "File picker isn't available in this build. Update Patterm, then try again."
    } else if error.contains("no xdg desktop portal") || error.contains("portal filechooser") {
        picker_unavailable_error()
    } else if error.contains("image_capture") {
        "Couldn't open a camera app."
    } else if error.contains("timed out") {
        "The file picker timed out. Try again."
    } else if error.contains("disconnected") || error.contains("worker stopped") {
        "The file picker closed unexpectedly. Try again."
    } else if error.contains("window is hidden") || error.contains("offscreen") {
        "Show the Patterm window, then try again."
    } else if error.contains("non-local")
        || error.contains("non local")
        || error.contains("local filesystem paths")
    {
        "Choose a local file, then try again."
    } else if error.contains("portal response") {
        "The file picker returned an unexpected response. Try again."
    } else {
        picker_generic_error()
    }
}

impl AppState {
    /// Any composer, project, thread, tab or connection change invalidates a pending picker.
    /// Its result and errors then belong to no current draft and are dropped. The menu that
    /// opens one closes too.
    pub(super) fn invalidate_attachment_picker(&mut self) {
        self.attachment_picker_epoch = self.attachment_picker_epoch.wrapping_add(1);
        self.attach_menu_open = false;
    }

    fn upload_owner(&self) -> Option<UploadOwner> {
        match self.tab {
            super::Tab::Bots => self.bots.selected().map(|b| UploadOwner::Bot(b.id.clone())),
            super::Tab::NewConversation => {
                self.selected_project_id.clone().map(UploadOwner::Launch)
            }
            _ => None,
        }
    }

    fn attachment_picker_scope(&self) -> AttachmentPickerScope {
        AttachmentPickerScope {
            epoch: self.attachment_picker_epoch,
            tab: self.tab,
            owner: self.upload_owner(),
            session: self.selected_session_id.clone(),
            project: self.selected_project_id.clone(),
            route: self.upload_route(),
        }
    }

    pub fn upload_route(&self) -> Option<String> {
        match self.tab {
            super::Tab::Bots => self.bots.selected()?.process_id.clone(),
            super::Tab::NewConversation => self.launch_upload_route(),
            _ => self.active_agent_process_id().map(str::to_owned),
        }
    }

    pub fn composer_files(&self) -> &[ComposerAttachment] {
        match self.upload_owner() {
            Some(owner) => self.supplemental_files.get(&owner).map_or(&[], Vec::as_slice),
            None => &self.conversation.attachments,
        }
    }

    fn composer_files_mut(&mut self) -> &mut Vec<ComposerAttachment> {
        match self.upload_owner() {
            Some(owner) => self.supplemental_files.entry(owner).or_default(),
            None => &mut self.conversation.attachments,
        }
    }

    pub(super) fn ready_files(&self) -> Vec<patterm_protocol::agents::AgentAttachment> {
        self.composer_files()
            .iter()
            .filter_map(|file| {
                Some(patterm_protocol::agents::AgentAttachment {
                    path: file.path.clone()?,
                    name: Some(file.name.clone()),
                    mime: Some(file.mime.clone()),
                })
            })
            .collect()
    }

    /// Opens the system screen for one of the `+` menu's places.
    pub fn pick_attachments(&mut self, source: AttachSource, tx: &mut Tx) {
        self.attach_menu_open = false;
        if !self.composer_takes_attachments() {
            return;
        }
        let scope = self.attachment_picker_scope();
        tx.pick_files(source.dialog(), move |st: &mut AppState, result, _tx| {
            st.finish_attachment_picker(&scope, result);
        });
    }

    fn finish_attachment_picker(
        &mut self,
        scope: &AttachmentPickerScope,
        result: Result<Option<Vec<FileHandle>>, FileDialogError>,
    ) {
        if scope != &self.attachment_picker_scope() || !self.composer_takes_attachments() {
            return;
        }
        match result {
            Ok(Some(handles)) => {
                for handle in handles {
                    self.add_attachment(handle);
                }
            }
            Ok(None) => {}
            Err(error) => self.picker_failed(&error),
        }
    }

    fn picker_failed(&mut self, error: &FileDialogError) {
        self.shell.feedback = Some((
            super::shell::Feedback::ActionFailed(attachment_picker_error(&error.0).into()),
            None,
        ));
    }

    pub fn add_attachment(&mut self, file: FileHandle) {
        let name = file.name().to_owned();
        let size = file.size();
        let mime = file.mime().map(str::to_owned);
        self.add_upload(name, mime, size, crate::net::UploadFile::Handle(file), None);
    }

    /// Attach files dropped onto a composer, under the same conditions as Attach and paste.
    pub fn drop_attachments(&mut self, files: &[FileHandle]) {
        if !self.composer_takes_attachments() {
            return;
        }
        for file in files {
            self.add_attachment(file.clone());
        }
    }

    /// `onPaste`: files on the clipboard become attachments, as Attach makes them, and the
    /// paste inserts no text. Returns false for a text-only paste, which the field inserts.
    /// A browser lists a pasted image both as a file and as an image, so files win.
    pub fn paste_attachments(&mut self, content: &rune::ClipboardContent) -> bool {
        let files = crate::net::UploadFile::from_clipboard(content);
        let any = !files.is_empty();
        // A bare image's bytes are already here for its thumbnail.
        let mut preview = (content.web_files().is_empty() && content.files().is_empty())
            .then(|| content.image().map(|image| image.png().to_vec()))
            .flatten();
        for file in files {
            let mime = match &file {
                crate::net::UploadFile::Handle(file) => file.mime().map(str::to_owned),
                crate::net::UploadFile::Web(file) => Some(file.mime().to_owned()),
            };
            self.add_upload(file.name().to_owned(), mime, file.size(), file, preview.take());
        }
        any
    }

    /// Whether the composer on screen accepts attachments now, as its paste, drop and picker
    /// handlers check: the thread composer while this client controls a running agent outside
    /// goal mode, a live bot composer this client can write to, and the new-conversation composer
    /// until its launch is sent (`views/composer.rs`, `views/bots.rs`, `new_conversation.rs`).
    pub(crate) fn composer_takes_attachments(&self) -> bool {
        match self.tab {
            super::Tab::NewConversation => !self.shell.launch_pending,
            super::Tab::Bots => self.bots.selected().is_some_and(|bot| {
                bot.enabled
                    && (bot.remote
                        || bot.process_id.is_some()
                        || self.conn == super::types::ConnState::Demo)
                    && !self.bot_observing()
            }),
            super::Tab::Conversation => {
                self.conversation_controlling() && !self.conversation_ended() && !self.goal_mode()
            }
            _ => false,
        }
    }

    fn add_upload(
        &mut self,
        name: String,
        mime: Option<String>,
        size: Option<u64>,
        file: crate::net::UploadFile,
        preview_bytes: Option<Vec<u8>>,
    ) {
        let id = uuid::new_v4();
        let mime = mime.filter(|mime| !mime.is_empty()).unwrap_or_else(|| attachment_mime(&name));
        let too_large = attachment_too_large(size);
        let thumbnail = if too_large {
            None
        } else {
            self.prepare_upload_thumbnail(&id, &mime, size, &file, preview_bytes)
        };
        let route = self.upload_route();
        self.composer_files_mut().push(ComposerAttachment {
            id: id.clone(),
            name,
            mime,
            size,
            status: if too_large {
                AttachmentStatus::Error(ATTACHMENT_TOO_LARGE.into())
            } else {
                AttachmentStatus::Uploading
            },
            path: None,
            route,
            upload_token: 0,
            file: Some(file),
            thumbnail,
        });
        if !too_large {
            self.upload_attachment(&id);
        }
    }

    fn upload_attachment(&mut self, id: &str) {
        let live = self.conn == ConnState::Live;
        let net = self.net.clone();
        let demo = self.conn == ConnState::Demo;
        let Some(mut route) = self
            .composer_files()
            .iter()
            .find(|attachment| attachment.id == id)
            .map(|attachment| attachment.route.clone())
        else {
            return;
        };
        let launch_draft = self.tab == super::Tab::NewConversation
            || self.selected_project_id.as_ref().is_some_and(|project| {
                self.supplemental_files
                    .get(&UploadOwner::Launch(project.clone()))
                    .is_some_and(|files| files.iter().any(|file| file.id == id))
            });
        let mut failure = None;
        if launch_draft {
            let expected = self.launch_upload_route();
            if route != expected {
                failure = Some(
                    "The launch target changed. Remove the attachment and attach it again.".into(),
                );
            } else {
                match self.launch_upload_host() {
                    Err(error) => failure = Some(error),
                    Ok(host) => {
                        let expected_process = host.map(|host| format!("{host}:new-conversation"));
                        if route != expected_process {
                            failure = Some(
                                "The launch target changed. Remove the attachment and attach it again."
                                    .into(),
                            );
                        } else {
                            route = expected_process;
                        }
                    }
                }
            }
        }
        self.upload_seq = self.upload_seq.wrapping_add(1);
        let token = self.upload_seq;
        let Some(attachment) = self.composer_files_mut().iter_mut().find(|a| a.id == id) else {
            return;
        };
        attachment.upload_token = token;
        if let Some(message) = failure {
            attachment.path = None;
            attachment.status = AttachmentStatus::Error(message);
            return;
        }
        let name = attachment.name.clone();
        let file = attachment.file.clone();
        let (Some(net), true, Some(file)) = (net, live, file) else {
            // Offline (demo): there is no store to upload to, so the file is ready locally.
            attachment.status = if demo {
                AttachmentStatus::Ready
            } else {
                AttachmentStatus::Error("Reconnect and retry the upload.".into())
            };
            return;
        };
        attachment.status = AttachmentStatus::Uploading;
        attachment.path = None;
        let path = upload_path(&name, route.as_deref());
        net.send(NetCommand::HttpUpload {
            id: format!("upload:{id}:{token}"),
            path,
            file,
        });
    }

    /// Upload a new-conversation draft's files again for another machine after its target
    /// changes. A paired host replaced under the same name is forced too, so a path stored on
    /// the old host is never sent to the new one.
    pub(super) fn reroute_launch_attachments(&mut self, force: bool) {
        let Some(project) = self.selected_project_id.clone() else {
            return;
        };
        let owner = UploadOwner::Launch(project);
        let active = self.launch_upload_route();
        let ids: Vec<String> = self
            .supplemental_files
            .get(&owner)
            .into_iter()
            .flatten()
            .filter(|attachment| force || attachment.route != active)
            .map(|attachment| attachment.id.clone())
            .collect();
        for id in ids {
            let mut too_large = false;
            if let Some(items) = self.supplemental_files.get_mut(&owner)
                && let Some(attachment) = items.iter_mut().find(|attachment| attachment.id == id)
            {
                too_large = matches!(
                    &attachment.status,
                    AttachmentStatus::Error(message) if message == ATTACHMENT_TOO_LARGE
                );
                attachment.route = active.clone();
                if !too_large {
                    attachment.path = None;
                    attachment.status = if attachment.file.is_some() {
                        AttachmentStatus::Uploading
                    } else {
                        AttachmentStatus::Error(
                            "Attach this file again for the chosen machine.".into(),
                        )
                    };
                }
            }
            if too_large {
                continue;
            }
            let has_file = self
                .supplemental_files
                .get(&owner)
                .and_then(|items| items.iter().find(|attachment| attachment.id == id))
                .is_some_and(|attachment| attachment.file.is_some());
            if has_file {
                self.upload_attachment(&id);
            } else {
                self.upload_seq = self.upload_seq.wrapping_add(1);
                if let Some(items) = self.supplemental_files.get_mut(&owner)
                    && let Some(attachment) =
                        items.iter_mut().find(|attachment| attachment.id == id)
                {
                    attachment.upload_token = self.upload_seq;
                }
            }
        }
    }

    pub fn retry_attachment(&mut self, id: &str) {
        if self.composer_files().iter().any(|a| a.id == id && a.file.is_some()) {
            self.upload_attachment(id);
        }
    }

    pub fn remove_attachment(&mut self, id: &str) {
        self.composer_files_mut().retain(|a| a.id != id);
    }

    /// Find an attachment by its unique id in the current composer, supplemental drafts, or
    /// per-thread drafts. Used to deliver async web preview results to the draft that owns them.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn composer_attachment_mut(&mut self, id: &str) -> Option<&mut ComposerAttachment> {
        self.conversation
            .attachments
            .iter_mut()
            .chain(self.supplemental_files.values_mut().flatten())
            .chain(self.drafts.values_mut().flat_map(|draft| draft.ui.attachments.iter_mut()))
            .find(|attachment| attachment.id == id)
    }

    /// `POST /api/upload` answered with `{ path }`, or failed.
    pub(crate) fn on_upload_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let (attachment_id, token) = match id.rsplit_once(':') {
            Some((base, token)) => match token.parse::<u64>() {
                Ok(token) => (base, Some(token)),
                Err(_) => (id, None),
            },
            None => (id, None),
        };
        let Some(attachment) = self
            .conversation
            .attachments
            .iter_mut()
            .chain(self.supplemental_files.values_mut().flatten())
            .chain(self.drafts.values_mut().flat_map(|d| d.ui.attachments.iter_mut()))
            .find(|a| a.id == attachment_id && token.is_none_or(|token| a.upload_token == token))
        else {
            return;
        };
        let path = result.as_ref().and_then(|v| v.get("path")).and_then(Value::as_str);
        match (ok, path) {
            (true, Some(path)) => {
                attachment.path = Some(path.to_owned());
                attachment.status = AttachmentStatus::Ready;
            }
            _ => {
                attachment.status =
                    AttachmentStatus::Error(error.unwrap_or_else(|| "The upload failed".into()));
            }
        }
    }

    /// Why Send is blocked by the attachments, if it is.
    pub fn attachments_block_send(&self) -> Option<String> {
        let attachments = self.composer_files();
        if self.tab == super::Tab::NewConversation && !attachments.is_empty() {
            if let Some(error) = self.launch_target_error() {
                return Some(error);
            }
            let route = self.launch_upload_route();
            if attachments.iter().any(|a| a.route != route) {
                return Some(
                    "Attachments belong to another machine. Remove them and attach again.".into(),
                );
            }
        }
        let active = self.upload_route();
        if attachments.iter().any(|a| a.status == AttachmentStatus::Uploading) {
            return Some("Wait for attachments to finish uploading".into());
        }
        if attachments
            .iter()
            .any(|a| matches!(a.status, AttachmentStatus::Error(_)) || a.remote(active.as_deref()))
        {
            return Some("Remove failed attachments first".into());
        }
        None
    }
}

/// The `/api/upload` path for one file. A paired new-conversation route is
/// `<host>:new-conversation`, which the relay routes by its host prefix.
pub(crate) fn upload_path(name: &str, route: Option<&str>) -> String {
    let mut path = format!("/api/upload?name={}", url_encode_component(name));
    if let Some(route) = route {
        path.push_str(&format!("&process_id={}", url_encode_component(route)));
    }
    path
}

// ---------------------------------------------------------------------------
// Phone agent settings drawer (`IntegratedControlDrawer.vue`)
// ---------------------------------------------------------------------------

/// Selector ids that are reasoning levels, least first, when a host advertises none.
pub const REASONING_SELECTOR_IDS: &[&str] = &["reasoning", "effort", "variant", "thought_level"];
/// The level value meaning "the harness default".
pub const DEFAULT_LEVEL: &str = "default";
/// List pages get a search field past this many options.
pub const DRAWER_FILTER_AFTER: usize = 6;

#[derive(Default)]
pub struct ControlDrawerState {
    pub open: bool,
    /// The list selector whose options page is showing.
    pub editing: Option<String>,
    pub filter: TextEdit,
    /// The level under a reasoning slider's thumb while it moves, by selector id.
    pub dragging: HashMap<String, usize>,
}

/// A reasoning selector's levels, least first, without `default`; empty for other selectors.
pub fn reasoning_levels(selector: &ControlSelector) -> Vec<&ControlOption> {
    if !REASONING_SELECTOR_IDS.contains(&selector.id.as_str()) {
        return Vec::new();
    }
    selector.options.iter().filter(|option| option.value != DEFAULT_LEVEL).collect()
}

pub fn has_default_level(selector: &ControlSelector) -> bool {
    selector.options.iter().any(|option| option.value == DEFAULT_LEVEL)
}

pub fn selected_label(selector: &ControlSelector) -> String {
    selector
        .options
        .iter()
        .find(|option| option.value == selector.value)
        .map(|option| option.label.clone())
        .unwrap_or_else(|| selector.label.clone())
}

/// Default sits where its label says it resolves, such as "Default (Medium)".
pub fn level_index(selector: &ControlSelector) -> usize {
    let levels = reasoning_levels(selector);
    if let Some(exact) = levels.iter().position(|level| level.value == selector.value) {
        return exact;
    }
    let label = selected_label(selector);
    levels
        .iter()
        .position(|level| label.contains(&format!("({})", level.label)))
        .unwrap_or(0)
}

impl AppState {
    pub fn open_control_drawer(&mut self) {
        self.conversation.close_all_pickers();
        self.conversation.drawer = ControlDrawerState {
            open: true,
            ..ControlDrawerState::default()
        };
    }

    pub fn close_control_drawer(&mut self) {
        self.conversation.drawer = ControlDrawerState::default();
    }

    pub fn drawer_edit(&mut self, selector_id: &str) {
        self.conversation.drawer.editing = Some(selector_id.to_owned());
        self.conversation.drawer.filter = TextEdit::new("");
    }

    pub fn drawer_back(&mut self) {
        self.conversation.drawer.editing = None;
        self.conversation.drawer.filter = TextEdit::new("");
    }

    /// Escape: a list page returns to the root first, then the drawer closes.
    pub fn drawer_escape(&mut self) -> bool {
        if !self.conversation.drawer.open {
            return false;
        }
        if self.conversation.drawer.editing.is_some() {
            self.drawer_back();
        } else {
            self.close_control_drawer();
        }
        true
    }

    /// The drawer stays open so several settings can change in one visit.
    pub fn drawer_choose(&mut self, selector_id: &str, value: &str) {
        let current = self
            .conversation
            .selectors()
            .iter()
            .find(|s| s.id == selector_id)
            .map(|s| s.value.clone());
        if current.as_deref() != Some(value) {
            self.configure_selector(selector_id, value);
        }
        self.conversation.drawer.dragging.remove(selector_id);
    }

    /// A reasoning slider moved to `index`; `done` commits the level.
    pub fn drawer_set_level(&mut self, selector_id: &str, index: usize, done: bool) {
        let Some(selector) =
            self.conversation.selectors().iter().find(|s| s.id == selector_id).cloned()
        else {
            return;
        };
        let levels = reasoning_levels(&selector);
        let index = index.min(levels.len().saturating_sub(1));
        if done {
            if let Some(level) = levels.get(index) {
                let value = level.value.clone();
                self.drawer_choose(selector_id, &value);
            }
        } else {
            self.conversation.drawer.dragging.insert(selector_id.to_owned(), index);
        }
    }

    /// The editing selector's options matching the page's search.
    pub fn drawer_options(&self) -> Vec<ControlOption> {
        let Some(id) = self.conversation.drawer.editing.as_deref() else {
            return Vec::new();
        };
        let Some(selector) = self.conversation.selectors().iter().find(|s| s.id == id) else {
            return Vec::new();
        };
        let query = self.conversation.drawer.filter.text.trim().to_lowercase();
        selector
            .options
            .iter()
            .filter(|option| {
                query.is_empty()
                    || option.label.to_lowercase().contains(&query)
                    || option.value.to_lowercase().contains(&query)
                    || option
                        .description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&query))
            })
            .cloned()
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Multi-step questions (`IntegratedQuestionCard.vue`)
// ---------------------------------------------------------------------------

impl ConversationUiState {
    pub fn question_step(&self, request: &QuestionRequest) -> usize {
        self.question_step
            .get(&request.id)
            .copied()
            .unwrap_or(0)
            .min(request.questions.len().saturating_sub(1))
    }

    /// An option or typed text is chosen (optional questions are not "answered").
    pub fn answered(&self, request: &QuestionRequest, question: &Question) -> bool {
        let key = answer_key(&request.id, &question.key);
        !self.custom_text(&key).is_empty()
            || self.answers.get(&key).is_some_and(|chosen| !chosen.is_empty())
    }

    /// Whether the "Something else" row reads as chosen.
    pub fn other_checked(&self, key: &str, multiple: bool) -> bool {
        let chosen = self.question_other.contains(key) || !self.custom_text(key).is_empty();
        if multiple {
            chosen
        } else {
            chosen && self.answers.get(key).is_none_or(|a| a.is_empty())
        }
    }

    /// Choose an option. A single answer drops any typed text; a multiple answer toggles.
    pub fn choose_question_option(&mut self, key: &str, label: &str, multiple: bool) {
        if multiple {
            self.toggle_choice(key, label, true);
        } else {
            self.question_other.remove(key);
            self.drafts.remove(key);
            self.choose_only(key, label);
        }
    }

    /// Choosing "Something else" clears a single answer's option; unticking drops the text.
    pub fn toggle_question_other(&mut self, key: &str, multiple: bool) {
        let checked = self.other_checked(key, multiple);
        if checked {
            self.question_other.remove(key);
            self.drafts.remove(key);
        } else {
            self.question_other.insert(key.to_owned());
            if !multiple {
                self.answers.remove(key);
            }
        }
    }
}

impl AppState {
    pub fn question_go(&mut self, request_id: &str, step: usize) {
        self.conversation.question_step.insert(request_id.to_owned(), step);
    }

    /// Send, or show the first unanswered question instead.
    pub fn question_send(&mut self, request: &QuestionRequest) {
        let unanswered =
            request.questions.iter().position(|q| !self.conversation.ready(request, q));
        match unanswered {
            None => {
                self.conversation.question_attempted.remove(&request.id);
                self.reply_question(request);
            }
            Some(index) => {
                self.question_go(&request.id, index);
                self.conversation.question_attempted.insert(request.id.clone());
            }
        }
    }

    /// Enter in a typed answer: next question, or send on the last.
    pub fn question_advance(&mut self, request: &QuestionRequest) {
        let step = self.conversation.question_step(request);
        if step + 1 >= request.questions.len() {
            self.question_send(request);
        } else {
            self.question_go(&request.id, step + 1);
        }
    }
}

// ---------------------------------------------------------------------------
// `notify_user` requests (`NotifyUserCard.vue`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct NotifyRequest {
    /// The transcript message id.
    pub id: String,
    pub title: String,
    pub message: String,
    pub urgent: bool,
    /// The child's request went to its parent agent instead of the owner.
    pub routed_to_parent: bool,
    pub created_at: Option<String>,
}

impl NotifyRequest {
    /// `HH:MM` from an RFC 3339 timestamp.
    pub fn time_label(&self) -> Option<String> {
        let at = self.created_at.as_deref()?;
        at.get(11..16).filter(|t| t.as_bytes().get(2) == Some(&b':')).map(str::to_owned)
    }
}

/// The `notify_user` request a tool message carries, if it is one.
pub fn notify_request(message: &Message) -> Option<NotifyRequest> {
    let tool = message.tool.as_ref()?;
    let is_notify =
        tool.name.ends_with("notify_user") || tool.tool.as_deref() == Some("notify_user");
    if !is_notify {
        return None;
    }
    let input = tool.input.as_ref().map(unwrap_tool_args);
    let field =
        |key: &str| input.and_then(|args| args.get(key)).and_then(Value::as_str).map(str::to_owned);
    let routed = tool
        .result
        .as_ref()
        .and_then(output_status)
        .is_some_and(|status| status == "routed_to_parent");
    Some(NotifyRequest {
        id: message.id.clone(),
        title: field("title").unwrap_or_else(|| "Needs your input".into()),
        message: field("message").unwrap_or_default(),
        urgent: field("urgency").as_deref() == Some("high"),
        routed_to_parent: routed,
        created_at: message.created_at.clone(),
    })
}

/// Tool input, unwrapped from a code-mode `{ arguments }` / `{ args }` envelope.
fn unwrap_tool_args(input: &Value) -> &Value {
    ["arguments", "args"]
        .iter()
        .find_map(|key| input.get(*key).filter(|v| v.is_object()))
        .unwrap_or(input)
}

/// `status` from a tool result: an object, JSON text, or MCP `content: [{ text }]`.
fn output_status(result: &Value) -> Option<String> {
    match result {
        Value::Object(map) => {
            if let Some(status) = map.get("status").and_then(Value::as_str) {
                return Some(status.to_owned());
            }
            map.get("content").or_else(|| map.get("output")).and_then(output_status)
        }
        Value::Array(items) => items.iter().find_map(|item| {
            item.get("text").and_then(output_status).or_else(|| output_status(item))
        }),
        Value::String(text) => serde_json::from_str::<Value>(text.trim())
            .ok()
            .filter(|v| !v.is_string())
            .and_then(|v| output_status(&v)),
        _ => None,
    }
}

impl ConversationUiState {
    pub fn track_notify(&mut self, message: &Message) {
        let Some(request) = notify_request(message) else {
            return;
        };
        if let Some(existing) = self.notifies.iter_mut().find(|n| n.id == request.id) {
            *existing = request;
        } else {
            self.notifies.push(request);
        }
    }

    fn hide_request(&mut self, key: &str) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.permissions.retain(|p| p.id != key);
            snapshot.questions.retain(|q| q.id != key);
            snapshot.forms.retain(|f| f.id != key);
        }
    }

    /// Drop an answered request and the answers drafted for it.
    pub(super) fn forget_request(&mut self, key: &str) {
        self.hide_request(key);
        let prefix = format!("{key}:");
        self.answers.retain(|k, _| !k.starts_with(&prefix));
        self.drafts.retain(|k, _| !k.starts_with(&prefix));
        self.question_other.retain(|k| !k.starts_with(&prefix));
        self.reject_notes.remove(key);
        self.question_step.remove(key);
        self.question_attempted.remove(key);
        self.form_errors.remove(key);
    }

    /// Requests the owner has not acknowledged yet.
    pub fn visible_notifies(&self) -> impl Iterator<Item = &NotifyRequest> {
        self.notifies.iter().filter(|n| !self.notify_dismissed.contains(&n.id))
    }

    pub fn dismiss_notify(&mut self, id: &str) {
        self.notify_dismissed.insert(id.to_owned());
    }
}

#[cfg(test)]
mod interaction_tests {
    use super::*;

    #[test]
    fn denial_feedback_and_pending_replies_are_scoped() {
        let mut app = AppState::demo();
        app.conversation = ConversationUiState::demo_prompts();
        app.conversation
            .reject_notes
            .insert("other".into(), TextEdit::new("other note"));
        app.conversation
            .pending_interactions
            .insert("token".into(), "perm_demo_1".into());
        app.reply_permission("perm_demo_1", PermissionChoice::Reject);
        assert!(app.conversation.permissions().iter().any(|p| p.id == "perm_demo_1"));
        app.interaction_reply("token", true, None);
        assert!(!app.conversation.permissions().iter().any(|p| p.id == "perm_demo_1"));
        assert_eq!(app.conversation.reject_notes["other"].text, "other note");
        assert!(!app.conversation.is_responding("perm_demo_1"));
    }

    #[test]
    fn a_refused_answer_keeps_what_was_typed() {
        let mut app = AppState::demo();
        app.conversation = ConversationUiState::demo_prompts();
        app.conversation
            .reject_notes
            .insert("perm_demo_1".into(), TextEdit::new("keep it"));
        let question = app.conversation.questions()[0].clone();
        let key = answer_key(&question.id, &question.questions[0].key);
        app.conversation.drafts.insert(key.clone(), TextEdit::new("mine"));
        let (note, question) = ("perm_demo_1".to_owned(), question.id);
        for (token, id) in [("t1", &note), ("t2", &question)] {
            app.conversation.pending_interactions.insert(token.into(), id.clone());
            app.interaction_reply(token, false, Some("Busy".into()));
        }
        assert_eq!(app.conversation.reject_notes[&note].text, "keep it");
        assert_eq!(app.conversation.drafts[&key].text, "mine");

        for (token, id) in [("t3", &note), ("t4", &question)] {
            app.conversation.pending_interactions.insert(token.into(), id.clone());
            app.interaction_reply(token, true, None);
        }
        assert!(!app.conversation.reject_notes.contains_key(&note));
        assert!(!app.conversation.drafts.contains_key(&key));
    }

    #[test]
    fn expired_history_drops_stale_rows() {
        let mut app = AppState::demo();
        app.conversation.older.rows = std::mem::take(&mut app.messages);
        assert!(!app.conversation.older.rows.is_empty());
        app.conversation.older.pending = Some("old".into());
        app.older_reply("old", None, Some("cursor expired".into()));
        assert!(app.conversation.older.rows.is_empty());
        assert!(app.conversation.older.error.is_none());
    }

    #[test]
    fn answering_an_interaction_marks_the_thread_and_switching_clears_it() {
        let mut app = AppState::demo();
        app.conversation = ConversationUiState::demo_prompts();
        assert!(!app.conversation.answered_interaction);
        app.reply_permission("perm_demo_1", PermissionChoice::Once);
        assert!(app.conversation.answered_interaction);

        if let Some(other) = app
            .sessions
            .iter()
            .find(|s| Some(&s.id) != app.selected_session_id.as_ref())
            .map(|s| s.id.clone())
        {
            app.select_session(&other);
            assert!(
                !app.conversation.answered_interaction,
                "another thread starts unanswered"
            );
        }
    }

    #[test]
    fn answering_a_question_or_form_marks_the_thread() {
        let mut app = AppState::demo();
        app.conversation = ConversationUiState::demo_prompts();
        app.conversation.answered_interaction = false;
        let question = app.conversation.questions()[0].clone();
        app.reply_question(&question);
        assert!(app.conversation.answered_interaction);
    }
}

#[cfg(test)]
mod upload_tests {
    use super::*;

    #[test]
    fn correctness_late_upload_and_send_replies_follow_the_original_thread() {
        let mut app = AppState::demo();
        let a = app.selected_session_id.clone().unwrap();
        let b = app.sessions.iter().find(|s| s.id != a).unwrap().id.clone();
        app.conversation.attachments.push(chip("private.txt", None));
        app.demo_failed_send();
        app.conversation.optimistic.insert("m_demo_failed".into(), None);
        app.select_session(&b);
        assert!(app.composer_files().is_empty());
        app.on_upload_reply("a", true, Some(serde_json::json!({"path":"/stored/private"})), None);
        app.mark_delivery_interrupted();
        assert!(app.conversation.optimistic.is_empty());
        app.select_session(&a);
        assert_eq!(app.ready_files()[0].path, "/stored/private");
        assert!(
            app.conversation
                .send_failure("m_demo_failed")
                .unwrap()
                .contains("Delivery unknown")
        );
        app.select_session(&b);
        app.on_agent_send_reply("m_demo_failed", Some(&serde_json::json!({"delivery":"accepted"})));
        assert!(app.conversation.optimistic.is_empty());
        app.select_session(&a);
        assert!(app.conversation.optimistic.is_empty());
        assert_eq!(app.messages.iter().filter(|row| row.id == "m_demo_failed").count(), 1);
    }

    /// A live thread with a window of `messages` and the agent's own `queue`.
    fn show_window(
        app: &mut AppState,
        revision: u64,
        messages: Vec<Message>,
        queue: &[(&str, QueueDelivery)],
    ) {
        let mut snapshot = ConversationUiState::demo_interactive().snapshot.unwrap();
        snapshot.revision = revision;
        snapshot.messages = messages;
        snapshot.queue = queue
            .iter()
            .map(|(id, delivery)| QueuedMessage {
                id: (*id).into(),
                text: "Check the phone".into(),
                delivery: *delivery,
                reason: None,
                error: None,
                created_at: Some("2026-12-08T17:03:00Z".into()),
                files: 0,
            })
            .collect();
        app.apply_conversation(AgentConversation {
            process_id: app.active_agent_process_id().unwrap().to_owned(),
            epoch: "e".into(),
            harness: "opencode".into(),
            snapshot,
            capabilities: None,
            placement: None,
            sandbox: None,
        });
    }

    fn message(id: &str, role: Role, at: &str) -> Message {
        let mut message = Message::new(id, role, MessageKind::Text, id);
        message.created_at = Some(at.into());
        message
    }

    fn live_thread() -> AppState {
        let mut app = AppState::demo();
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.conversation = ConversationUiState::default();
        app.messages.clear();
        app.composer = TextEdit::new("");
        app
    }

    #[test]
    fn composer_followups_have_independent_receipts() {
        let mut app = live_thread();
        show_window(&mut app, 1, vec![], &[]);
        app.conversation.observing = false;
        app.composer = TextEdit::new("First");
        app.send_chat_message();
        let first = app.messages.last().unwrap().id.clone();
        assert!(!app.can_send_message());
        app.composer = TextEdit::new("Second");
        assert!(app.can_send_message());
        app.send_chat_message();
        let second = app.messages.last().unwrap().id.clone();
        assert_ne!(first, second);
        app.on_agent_send_reply(&second, Some(&serde_json::json!({"delivery":"held"})));
        assert!(app.conversation.is_send_pending(&first));
        app.on_agent_send_reply(&first, None);
        app.composer = TextEdit::new("Third");
        assert!(app.can_send_message());
        app.composer = TextEdit::new("/new");
        assert!(!app.can_send_message());
    }

    #[test]
    fn an_accepted_prompt_stays_until_its_native_row_or_queue_entry_replaces_it() {
        let mut app = live_thread();
        let first = || message("first", Role::Assistant, "2026-12-08T17:00:00Z");
        show_window(&mut app, 1, vec![first()], &[]);
        app.push_prompt("Check the phone", Value::Array(Vec::new()));
        let id = app.messages.last().unwrap().id.clone();
        app.on_agent_send_reply(&id, Some(&serde_json::json!({ "delivery": "accepted" })));
        assert!(!app.conversation.sending());
        show_window(&mut app, 2, vec![first()], &[]);
        assert_eq!(app.messages.last().unwrap().id, id, "nothing lists it yet");

        // The agent's own queue lists it, then admits it, with a read between the two.
        let native = format!("msg_{id}");
        show_window(&mut app, 3, vec![first()], &[(&native, QueueDelivery::Queue)]);
        assert_eq!(app.messages.len(), 1);
        assert_eq!(app.conversation.queued_rows[0].id, native);
        show_window(&mut app, 4, vec![first()], &[]);
        assert_eq!(app.messages.last().unwrap().id, id, "it left the queue first");
        assert!(app.conversation.queued_rows.is_empty());
        let mut echo = message(&native, Role::User, "2026-12-08T17:04:00Z");
        echo.client_message_id = Some(id.clone());
        show_window(&mut app, 5, vec![first(), echo], &[]);
        let ids: Vec<_> = app.messages.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["first", native.as_str()]);
        assert!(app.conversation.accepted.is_empty() && app.conversation.queued_copies.is_empty());

        // Patterm's held queue has its own list, so the transcript doesn't repeat it.
        app.push_prompt("Check the phone", Value::Array(Vec::new()));
        let held = app.messages.last().unwrap().id.clone();
        app.on_agent_send_reply(&held, Some(&serde_json::json!({ "delivery": "held" })));
        show_window(&mut app, 6, vec![first()], &[(&held, QueueDelivery::Held)]);
        assert!(app.messages.iter().all(|row| row.id != held));
        app.update_queue(&held, QueueAction::Cancel);
        show_window(&mut app, 7, vec![first()], &[]);
        assert!(app.messages.iter().all(|row| row.id != held), "cancelled for good");
    }

    #[test]
    fn a_queued_prompt_is_taken_back_only_once_the_agent_gives_it_up() {
        let mut app = live_thread();
        let queue = [("msg_a", QueueDelivery::Queue)];
        let window = || vec![message("first", Role::Assistant, "2026-12-08T17:00:00Z")];
        show_window(&mut app, 1, window(), &queue);
        app.conversation.observing = false;
        app.composer = TextEdit::new("My draft");

        app.edit_queued("msg_a");
        assert!(app.conversation.taking_back("msg_a") && !app.can_change_queued("msg_a"));
        app.on_agent_queue_reply("msg_a", false);
        assert_eq!(app.composer.text, "My draft", "a refusal changes nothing");
        assert_eq!(app.conversation.queued_rows.len(), 1);

        app.edit_queued("msg_a");
        app.on_agent_queue_reply("msg_a", true);
        assert_eq!(app.composer.text, "My draft\n\nCheck the phone");
        assert!(app.conversation.queued_rows.is_empty() && app.conversation.queue().is_empty());

        // A dropped connection, here or to the agent's host, leaves the answer unknown, so the
        // text is kept, not sent.
        for error in [
            "Connection lost. Delivery unknown. Check before retrying.",
            "Server Error",
        ] {
            show_window(&mut app, 2, window(), &queue);
            app.conversation.observing = false;
            app.composer = TextEdit::new("");
            app.resend_queued("msg_a");
            app.on_net_event(
                crate::net::NetEvent::RpcReply {
                    id: "agent_queue:msg_a".into(),
                    ok: false,
                    result: None,
                    error: Some(error.into()),
                },
                &mut rune::Tx::default(),
            );
            assert_eq!(app.composer.text, "Check the phone", "{error}");
        }
        app.mark_delivery_interrupted();
        assert_eq!(app.composer.text, "Check the phone", "kept once");

        // Answered after moving to another thread, the text waits in its own thread's draft.
        show_window(&mut app, 3, window(), &queue);
        app.composer = TextEdit::new("");
        app.conversation.observing = false;
        app.edit_queued("msg_a");
        let own = app.selected_session_id.clone().unwrap();
        let other = app.sessions.iter().find(|s| s.id != own).unwrap().id.clone();
        app.switch_session(Some(other));
        app.on_agent_queue_reply("msg_a", true);
        assert_eq!(app.composer.text, "");
        app.switch_session(Some(own));
        assert_eq!(app.composer.text, "Check the phone");
    }

    #[test]
    fn an_undelivered_prompt_keeps_its_place_and_goes_again_under_a_new_id() {
        let mut app = live_thread();
        let window = || {
            vec![
                message("before", Role::User, "2026-12-08T17:00:00Z"),
                message("after", Role::Assistant, "2026-12-08T17:05:00Z"),
            ]
        };
        let queue = [("msg_a", QueueDelivery::Undelivered)];
        show_window(&mut app, 1, window(), &queue);
        let ids: Vec<_> = app.messages.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["before", "msg_a", "after"]);

        app.conversation.observing = false;
        app.resend_queued("msg_a");
        assert_eq!(app.messages.len(), 3, "the old copy is dismissed first");
        app.on_agent_queue_reply("msg_a", true);
        let sent = app.messages.last().unwrap();
        assert_eq!(sent.text, "Check the phone");
        assert!(sent.id != "msg_a" && app.conversation.is_send_pending(&sent.id));
        assert!(app.messages.iter().all(|row| row.id != "msg_a"));
    }

    #[test]
    fn resume_pagination_counts_filtered_rows() {
        let mut app = AppState::demo();
        app.run_patterm_command("resume", "");
        let picker = app.conversation.resume.as_ref().unwrap();
        let seq = picker.seq;
        let mut rows: Vec<_> = (0..RESUME_PAGE)
            .map(|i| {
                serde_json::json!({
                    "id":format!("row_{i}"), "provider":picker.provider,
                    "providerConversationId":format!("native_{i}")
                })
            })
            .collect();
        app.conn = ConnState::Live;
        rows[0]["sessionId"] = app.active_session().unwrap().id.clone().into();
        app.on_agent_workflow_reply(
            &format!("resume_pick:{seq}:0"),
            true,
            Some(serde_json::json!({"conversations":rows})),
            None,
        );
        let picker = app.conversation.resume.as_ref().unwrap();
        assert_eq!(picker.results.len(), RESUME_PAGE - 1);
        assert!(picker.has_more);
        assert_eq!(picker.next_offset, RESUME_PAGE);
    }

    #[test]
    fn slash_commands_route_like_vue_and_keep_their_draft_until_accepted() {
        let mut app = AppState::demo();
        app.conversation = ConversationUiState::demo_shell();
        let names: Vec<String> = app.composer_commands().into_iter().map(|c| c.name).collect();
        assert_eq!(&names[..3], ["new", "resume", "restart"], "Patterm's commands lead");
        assert!(names.contains(&"compact".to_owned()));

        // Only a known name, alone or with arguments, is a command; arguments stay literal.
        assert_eq!(
            app.slash_command("/compact keep the\n  test notes"),
            Some(("compact".into(), "keep the\n  test notes".into()))
        );
        assert_eq!(app.slash_command("/compact"), Some(("compact".into(), String::new())));
        assert_eq!(app.slash_command("/compacted now"), None, "unknown names are prompts");
        assert_eq!(app.slash_command("please /compact"), None);
        app.conversation.attachments.push(chip("a.txt", None));
        assert_eq!(app.slash_command("/compact"), None, "attachments make it a prompt");
        app.conversation.attachments.clear();

        // A native command in flight holds Send and keeps its draft; acceptance clears it
        // only while it is unchanged, and nothing joins the transcript.
        let rows = app.messages.len();
        app.composer = TextEdit::new("/compact now");
        app.conversation.command = Some(CommandSend {
            token: "t1".into(),
            name: "compact".into(),
            text: "now".into(),
            raw: "/compact now".into(),
        });
        assert!(app.conversation.sending());
        app.send_chat_message();
        assert_eq!(
            app.composer.text, "/compact now",
            "a pending command blocks the next send"
        );
        app.on_agent_workflow_reply("agent_command:t1", true, None, None);
        assert!(app.conversation.command.is_none());
        assert_eq!(app.composer.text, "");
        assert_eq!(app.messages.len(), rows);

        // Losing the connection meanwhile frees Send and asks, never resending by itself.
        app.composer = TextEdit::new("/compact");
        app.conversation.command = Some(CommandSend {
            token: "t0".into(),
            name: "compact".into(),
            text: String::new(),
            raw: "/compact".into(),
        });
        app.bots.busy = true;
        app.mark_delivery_interrupted();
        assert!(app.conversation.command.is_none() && !app.bots.busy);
        assert!(app.conversation.uncertain.take().is_some_and(|sent| sent.command.is_some()));

        // A rejection keeps the draft and shows why; a lost reply is uncertain, never resent.
        app.composer = TextEdit::new("/compact");
        app.conversation.command = Some(CommandSend {
            token: "t2".into(),
            name: "compact".into(),
            text: String::new(),
            raw: "/compact".into(),
        });
        app.on_agent_workflow_reply(
            "agent_command:t2",
            false,
            None,
            Some("OpenCode server version mismatch: 1 != 2".into()),
        );
        assert_eq!(app.composer.text, "/compact");
        assert!(app.conversation.restart_needs_server);
        assert!(app.conversation.recovery_error.is_some());
        // The server restart finishing for an agent no longer open restarts nothing else.
        app.on_agent_workflow_reply("opencode_restart:elsewhere", true, None, None);
        assert!(!app.conversation.restarting && app.shell.feedback.is_some());
        app.conversation.command = Some(CommandSend {
            token: "t3".into(),
            name: "compact".into(),
            text: String::new(),
            raw: "/compact".into(),
        });
        app.on_agent_workflow_reply(
            "agent_command:t3",
            false,
            None,
            Some("Connection lost. Delivery unknown. Check before retrying.".into()),
        );
        assert!(app.conversation.uncertain.is_some());
        // A server fault, local or relayed, or a paired link that closed or timed out, is
        // no refusal either.
        for (token, error) in [
            ("t3a", Some("Server Error")),
            ("t3b", None),
            ("t3d", Some("The link closed.")),
            (
                "t3h",
                Some("Connection lost. workstation dropped before it answered."),
            ),
            ("t3e", Some("workstation did not answer in time.")),
        ] {
            app.conversation.uncertain = None;
            app.conversation.recovery_error = None;
            app.conversation.command = Some(CommandSend {
                token: token.into(),
                name: "compact".into(),
                text: String::new(),
                raw: "/compact".into(),
            });
            app.on_agent_workflow_reply(
                &format!("agent_command:{token}"),
                false,
                None,
                error.map(str::to_owned),
            );
            assert!(
                app.conversation.uncertain.is_some(),
                "{error:?} leaves delivery unknown"
            );
            assert!(app.conversation.recovery_error.is_none());
        }
        assert!(send_unconfirmed("workstation did not answer in time."));
        assert!(!send_unconfirmed("workstation is not connected."));
        // A definitive refusal leaves nothing pending: the draft stays to edit and send.
        for (token, error) in [
            ("t3f", "workstation is not connected."),
            (
                "t3g",
                "The agent is running a compaction turn and cannot take this yet; try again when it ends.",
            ),
        ] {
            app.conversation.uncertain = None;
            app.conversation.recovery_error = None;
            app.composer = TextEdit::new("/compact");
            app.conversation.command = Some(CommandSend {
                token: token.into(),
                name: "compact".into(),
                text: String::new(),
                raw: "/compact".into(),
            });
            app.on_agent_workflow_reply(
                &format!("agent_command:{token}"),
                false,
                None,
                Some(error.into()),
            );
            assert!(app.conversation.uncertain.is_none(), "{error} is a refusal");
            assert!(!app.conversation.sending(), "{error} frees Send");
            assert_eq!(app.conversation.recovery_error.as_deref(), Some(error));
            assert_eq!(app.composer.text, "/compact");
        }
        // An explicit uncertain outcome, should a host answer with one, is held too.
        app.conversation.uncertain = None;
        app.conversation.command = Some(CommandSend {
            token: "t3c".into(),
            name: "compact".into(),
            text: String::new(),
            raw: "/compact".into(),
        });
        app.on_agent_workflow_reply(
            "agent_command:t3c",
            true,
            Some(serde_json::json!({ "delivery": "uncertain", "error": "may have" })),
            None,
        );
        let uncertain = app.conversation.uncertain.clone().expect("uncertain");
        assert_eq!(uncertain.command, Some(("compact".into(), String::new())));
        assert!(app.conversation.command.is_none());
        // Unknown delivery holds Enter, so nothing runs twice by accident; Dismiss is the
        // explicit way on and keeps the draft.
        app.composer = TextEdit::new("/compact");
        app.send_chat_message();
        assert!(app.conversation.command.is_none() && app.conversation.uncertain.is_some());
        assert_eq!(app.composer.text, "/compact");
        app.dismiss_uncertain_command();
        assert!(app.conversation.uncertain.is_none());
        assert_eq!(app.composer.text, "/compact");

        // A reply that arrives after the owner moved on settles the right thread.
        let a = app.selected_session_id.clone().unwrap();
        let b = app.sessions.iter().find(|s| s.id != a).unwrap().id.clone();
        app.conversation.command = Some(CommandSend {
            token: "t4".into(),
            name: "compact".into(),
            text: String::new(),
            raw: "/compact".into(),
        });
        app.select_session(&b);
        app.composer = TextEdit::new("other draft");
        app.on_agent_workflow_reply("agent_command:t4", true, None, None);
        assert_eq!(app.composer.text, "other draft");
        app.select_session(&a);
        assert!(app.conversation.command.is_none());
        assert_eq!(app.composer.text, "");

        // `/resume` opens a picker scoped to this agent's harness and project, on its
        // host, and replaces this tab. Only the newest read lands.
        app.run_patterm_command("resume", " parity ");
        let picker = app.conversation.resume.as_ref().expect("resume picker");
        let session = app.active_session().unwrap();
        assert_eq!(picker.query.text, "parity");
        assert_eq!(picker.provider, session.harness);
        assert_eq!(picker.history_project.as_deref(), Some(session.project_id.as_str()));
        assert_eq!(
            picker.replace_process_id.as_deref(),
            Some(session.process_id.as_str())
        );
        assert_eq!(picker.error.as_deref(), Some(RESUME_OFFLINE_ERROR));
        let segments = match_segments("before \u{2}match\u{3} after");
        assert_eq!(
            segments,
            vec![
                MatchSegment {
                    text: "before ".into(),
                    matched: false
                },
                MatchSegment {
                    text: "match".into(),
                    matched: true
                },
                MatchSegment {
                    text: " after".into(),
                    matched: false
                },
            ],
            "search markers split matched spans instead of showing raw control characters"
        );
        let own = session.process_id.clone();
        let app_provider = session.harness.clone();
        let seq = picker.seq;
        let page = |provider: &str, ids: &[(&str, Option<&str>)]| {
            serde_json::json!({ "conversations": ids.iter().map(|(id, process)| {
                serde_json::json!({
                    "id": id, "provider": provider,
                    "providerConversationId": format!("native_{id}"),
                    "processId": process, "messageCount": 1
                })
            }).collect::<Vec<_>>() })
        };
        app.conversation.resume.as_mut().unwrap().seq += 1;
        app.on_agent_workflow_reply(
            &format!("resume_pick:{seq}:search"),
            true,
            Some(page(&app_provider, &[("stale", None)])),
            None,
        );
        assert!(
            app.conversation.resume.as_ref().unwrap().results.is_empty(),
            "stale read dropped"
        );
        app.on_agent_workflow_reply(
            &format!("resume_pick:{}:search", seq + 1),
            true,
            Some(page(
                &app_provider,
                &[("mine", Some(own.as_str())), ("other", Some("proc_x"))],
            )),
            None,
        );
        let ids: Vec<&str> = app
            .conversation
            .resume
            .as_ref()
            .unwrap()
            .visible()
            .iter()
            .map(|entry| entry.id.as_str())
            .collect();
        assert_eq!(ids, ["other"], "a live agent's own conversation is already open");

        let previous = app.conversation.resume.as_ref().unwrap().seq;
        app.close_resume();
        app.run_patterm_command("resume", " parity ");
        let fresh = app.conversation.resume.as_ref().expect("reopened picker");
        assert_ne!(fresh.seq, previous, "reopening never reuses a read token");
        app.on_agent_workflow_reply(
            &format!("resume_pick:{previous}:search"),
            true,
            Some(page(&app_provider, &[("late", None)])),
            None,
        );
        assert!(
            app.conversation.resume.as_ref().unwrap().results.is_empty(),
            "a closed picker's read cannot land after reopening"
        );
        app.close_resume();

        // A read or activation belongs to the paired host identity captured when it began.
        app.run_patterm_command("resume", "");
        let picker = app.conversation.resume.as_mut().unwrap();
        picker.host = Some("work".into());
        picker.peer_id = Some("peer_a".into());
        picker.seq += 1;
        let guarded_seq = picker.seq;
        app.peers.insert("work".into(), "peer_a".into());
        app.peers.insert("work".into(), "peer_b".into());
        app.on_agent_workflow_reply(
            &format!("resume_pick:{guarded_seq}:search"),
            true,
            Some(page(&app_provider, &[("wrong_host", None)])),
            None,
        );
        let picker = app.conversation.resume.as_ref().unwrap();
        assert!(picker.results.is_empty(), "a replaced paired host's read is dropped");
        assert_eq!(picker.error.as_deref(), Some(RESUME_HOST_CHANGED));
        app.close_resume();
        app.peers.clear();

        // Offline resume reports why instead of sending an activation.
        app.run_patterm_command("resume", "");
        app.resume_pick("conv_offline");
        let picker = app.conversation.resume.as_ref().unwrap();
        assert_eq!(picker.error.as_deref(), Some(RESUME_OFFLINE_ERROR));
        assert!(!picker.busy && app.resume.in_flight.is_empty());
        app.close_resume();

        // Typed searches wait for the debounce, and stale reads or activations never land.
        let mut live = AppState::demo();
        live.conn = ConnState::Live;
        live.net = Some(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        let mut tx = rune::Tx::default();
        live.run_patterm_command("resume", "deploy");
        let picker = live.conversation.resume.as_ref().expect("live picker");
        assert!(picker.search_pending && !picker.loading);
        let first_seq = picker.seq;
        assert!(
            !live.resume_picker_poll(0.0, &mut tx),
            "debounce starts on the first poll"
        );
        assert_eq!(live.conversation.resume.as_ref().unwrap().seq, first_seq);
        assert!(!live.resume_picker_poll(0.17, &mut tx));
        assert!(live.resume_picker_poll(0.19, &mut tx), "the due search sends");
        let picker = live.conversation.resume.as_ref().unwrap();
        assert!(picker.loading && !picker.search_pending);
        assert_ne!(picker.seq, first_seq);
        let live_provider = live.conversation.resume.as_ref().unwrap().provider.clone();
        live.on_agent_workflow_reply(
            &format!("resume_pick:{first_seq}:search"),
            true,
            Some(page(&live_provider, &[("stale_debounce", None)])),
            None,
        );
        assert!(live.conversation.resume.as_ref().unwrap().results.is_empty());
        let seq = live.conversation.resume.as_ref().unwrap().seq;
        live.on_agent_workflow_reply(
            &format!("resume_pick:{seq}:search"),
            true,
            Some(page(&live_provider, &[("fresh", None)])),
            None,
        );
        assert_eq!(
            live.conversation
                .resume
                .as_ref()
                .unwrap()
                .results
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["fresh"]
        );

        // Unsupported/missing native ids, another provider and live sessions are
        // filtered by the shared resumability rule; an ended session's row stays.
        let mut ended = live.sessions[0].clone();
        ended.id = "sess_ended".into();
        ended.status = "exited".into();
        live.sessions.push(ended);
        let seq = live.conversation.resume.as_ref().unwrap().seq;
        live.on_agent_workflow_reply(
            &format!("resume_pick:{seq}:search"),
            true,
            Some(serde_json::json!({ "conversations": [
                {"id": "wrong_provider", "provider": "claude",
                 "providerConversationId": "native_wrong", "updatedAt": "2026-12-17T10:00:00Z"},
                {"id": "no_native", "provider": live_provider.clone(),
                 "updatedAt": "2026-12-17T10:00:00Z"},
                {"id": "unknown_provider", "provider": "mystery",
                 "providerConversationId": "native_mystery", "updatedAt": "2026-12-17T10:00:00Z"},
                {"id": "live_session", "provider": live_provider.clone(),
                 "providerConversationId": "native_live", "sessionId": "sess_rune_spike",
                 "updatedAt": "2026-12-17T10:00:00Z"},
                {"id": "ended_session", "provider": live_provider.clone(),
                 "providerConversationId": "native_ended", "sessionId": "sess_ended",
                 "updatedAt": "2026-12-17T10:00:00Z"},
                {"id": "fresh", "provider": live_provider.clone(),
                 "providerConversationId": "native_fresh", "updatedAt": "2026-12-17T10:00:00Z"}
            ]})),
            None,
        );
        assert_eq!(
            live.conversation
                .resume
                .as_ref()
                .unwrap()
                .results
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["ended_session", "fresh"]
        );

        live.resume_pick("conv_fresh");
        let first_token =
            live.conversation.resume.as_ref().unwrap().activation.expect("activation");
        let first_request =
            live.resume.in_flight.last().expect("shared resume request").request_id.clone();
        assert!(first_request.starts_with("resume_shared:go:"));
        assert!(live.conversation.resume.as_ref().unwrap().busy);
        live.close_resume();
        assert!(
            live.conversation.resume.is_none() && !live.resume.in_flight.is_empty(),
            "a pending launch outlives the dialog"
        );
        live.run_patterm_command("resume", "");
        live.resume_on_reply(
            &first_request,
            true,
            Some(serde_json::json!({ "session_id": "previous_launch" })),
            None,
        );
        assert!(
            live.conversation.resume.is_some(),
            "a fresh picker survives an earlier reply"
        );
        live.resume_pick("conv_next");
        let next_token = live
            .conversation
            .resume
            .as_ref()
            .unwrap()
            .activation
            .expect("second activation");
        let next_request = live.resume.in_flight.last().expect("second request").request_id.clone();
        assert_ne!(next_token, first_token);
        live.resume_on_reply(
            &first_request,
            true,
            Some(serde_json::json!({ "session_id": "stale_sess" })),
            None,
        );
        let picker = live.conversation.resume.as_ref().expect("newer dialog stays open");
        assert_eq!(
            picker.activation,
            Some(next_token),
            "a stale activation reply is ignored"
        );
        live.resume_on_reply(&next_request, false, None, Some("refused".into()));
        let picker = live.conversation.resume.as_ref().unwrap();
        assert!(!picker.busy && picker.activation.is_none());
        assert_eq!(picker.error.as_deref(), Some("refused"));
        assert!(live.resume.in_flight.is_empty());

        live.close_resume();
        live.run_patterm_command("resume", "");
        {
            let picker = live.conversation.resume.as_mut().unwrap();
            picker.host = Some("work".into());
            picker.peer_id = Some("peer_a".into());
        }
        live.peers.insert("work".into(), "peer_a".into());
        live.resume_pick("work:conv_peer");
        let peer_request =
            live.resume.in_flight.last().expect("peer resume request").request_id.clone();
        live.close_resume();
        live.peers.insert("work".into(), "peer_b".into());
        live.resume_on_reply(
            &peer_request,
            true,
            Some(serde_json::json!({ "session_id": "work:sess" })),
            None,
        );
        assert!(
            live.resume.activations.is_empty(),
            "a replaced paired host's activation is dropped before navigation"
        );
        assert!(live.resume.in_flight.is_empty());

        // An accepted launch still navigates after the dialog closed.
        live.close_resume();
        live.run_patterm_command("resume", "");
        live.resume_pick("conv_closed");
        let closed_request =
            live.resume.in_flight.last().expect("closed activation").request_id.clone();
        live.close_resume();
        live.resume_on_reply(
            &closed_request,
            true,
            Some(serde_json::json!({ "session_id": "sess_resumed" })),
            None,
        );
        assert!(live.resume.in_flight.is_empty());
        assert!(live.conversation.resume.is_none());
        assert!(
            live.resume
                .activations
                .iter()
                .any(|pending| pending.session_id == "sess_resumed"),
            "accepted launch waits for the workbench"
        );

        live.run_patterm_command("resume", "");
        live.resume_pick("conv_background");
        let background_request =
            live.resume.in_flight.last().expect("background request").request_id.clone();
        let original = live.active_session().unwrap().clone();
        let mut other = original.clone();
        other.id = "other_session".into();
        other.process_id = "other_process".into();
        live.sessions.push(other);
        live.select_session("other_session");
        live.resume_on_reply(
            &background_request,
            true,
            Some(serde_json::json!({ "session_id": original.id })),
            None,
        );
        assert_eq!(live.selected_session_id.as_deref(), Some("other_session"));
        assert!(live.resume.in_flight.is_empty());

        // A stopped agent offers only /restart and /resume, and sends nothing else.
        let session = app.selected_session_id.clone().unwrap();
        app.sessions.iter_mut().find(|s| s.id == session).unwrap().status = "exited".into();
        let names: Vec<String> = app.composer_commands().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["restart", "resume", "handoff"]);
        assert_eq!(app.slash_command("/compact"), None);
        let rows = app.messages.len();
        app.composer = TextEdit::new("hello");
        app.send_chat_message();
        assert_eq!(app.messages.len(), rows, "a stopped agent takes no prompt");
        assert_eq!(app.composer.text, "hello");
    }

    #[test]
    fn correctness_files_and_launch_replies_stay_with_their_recipient() {
        let mut app = AppState::demo();
        let first = app.selected_project_id.clone().unwrap();
        let second = app.projects.iter().find(|p| p.id != first).unwrap().id.clone();
        app.open_new_conversation();
        app.shell.launch_prompt = rune::TextEdit::new("one");
        app.composer_files_mut().push(chip("launch.txt", None));
        app.on_upload_reply("a", true, Some(serde_json::json!({"path":"/stored/one"})), None);
        assert_eq!(app.ready_files()[0].path, "/stored/one");
        app.shell.launch_origin = Some((first.clone(), "one".into(), vec!["a".into()]));
        app.select_project(&second);
        assert!(app.composer_files().is_empty());
        assert!(app.shell.launch_prompt.text.is_empty());
        app.shell.launch_prompt = rune::TextEdit::new("two");
        app.launcher_on_launch_reply(true, Some(&serde_json::json!({"session_id":"other"})));
        assert_eq!(app.shell.launch_prompt.text, "two");
        assert_ne!(app.selected_session_id.as_deref(), Some("other"));
        app.select_project(&first);
        assert!(app.composer_files().is_empty());
        app.select_bot("assistant");
        app.composer_files_mut().push(chip("bot.txt", None));
        app.select_bot("catwalk");
        assert!(app.composer_files().is_empty());
        app.on_upload_reply("a", true, Some(serde_json::json!({"path":"/stored/bot"})), None);
        app.select_bot("assistant");
        assert_eq!(app.ready_files()[0].path, "/stored/bot");
    }

    #[test]
    fn picker_results_are_scoped_to_the_draft_and_errors_are_safe() {
        use crate::state::shell::Feedback;

        let mut app = AppState::demo();
        let first = app.selected_project_id.clone().unwrap();
        let second = app.projects.iter().find(|p| p.id != first).unwrap().id.clone();
        let first_session = app.selected_session_id.clone().unwrap();
        let other_session = app.sessions.iter().find(|s| s.id != first_session).unwrap().id.clone();
        let picked = || FileHandle::from_bytes("notes.txt", b"one".to_vec());

        // A result attaches to the thread that opened the picker.
        let scope = app.attachment_picker_scope();
        app.finish_attachment_picker(&scope, Ok(Some(vec![picked()])));
        assert_eq!(app.composer_files().len(), 1);
        app.finish_attachment_picker(&scope, Ok(Some(vec![picked()])));
        assert_eq!(
            app.composer_files().len(),
            2,
            "separate picks are not silently blocked"
        );

        // Cancellation is silent.
        app.shell.feedback = None;
        app.finish_attachment_picker(&scope, Ok(None));
        assert_eq!(app.composer_files().len(), 2);
        assert!(app.shell.feedback.is_none());

        // Picker failures show a safe, actionable notice, never raw provider details.
        app.finish_attachment_picker(
            &scope,
            Err(FileDialogError(
                "no XDG desktop portal FileChooser is available".into(),
            )),
        );
        assert!(matches!(
            &app.shell.feedback,
            Some((Feedback::ActionFailed(message), _))
                if message == "File picker unavailable. Check xdg-desktop-portal."
        ));
        app.shell.feedback = None;
        app.finish_attachment_picker(
            &scope,
            Err(FileDialogError(
                "D-Bus error: file dialog returned a non-local URI: file:///home/private/secret.pdf"
                    .into(),
            )),
        );
        let Some((Feedback::ActionFailed(message), _)) = &app.shell.feedback else {
            panic!("picker error shown");
        };
        assert_eq!(message, "Choose a local file, then try again.");
        assert!(!message.contains("private") && !message.contains("file://"));
        assert_eq!(
            attachment_picker_error("a file dialog is already open"),
            "A file picker is already open. Finish or close it first."
        );
        assert_eq!(
            attachment_picker_error("file dialogs need Rune's native-file-dialog feature"),
            "File picker isn't available in this build. Update Patterm, then try again."
        );
        assert!(attachment_picker_error("zbus: something opaque").starts_with("Couldn't open"));
        app.shell.feedback = None;

        // A result from a picker opened for another thread is dropped, not attached to this one.
        app.select_session(&other_session);
        app.shell.feedback = None;
        let stale = scope.clone();
        app.finish_attachment_picker(&stale, Ok(Some(vec![picked()])));
        app.finish_attachment_picker(
            &stale,
            Err(FileDialogError(
                "no XDG desktop portal FileChooser is available".into(),
            )),
        );
        assert!(app.composer_files().is_empty());
        assert!(app.shell.feedback.is_none(), "stale picker errors do not surface");
        app.select_session(&first_session);
        app.finish_attachment_picker(&stale, Ok(Some(vec![picked()])));
        assert_eq!(app.composer_files().len(), 2, "original draft is unchanged");

        // Changing the session's agent route invalidates an open picker too.
        let route_scope = app.attachment_picker_scope();
        app.sessions.iter_mut().find(|s| s.id == first_session).unwrap().process_id =
            "agent_restarted".into();
        app.finish_attachment_picker(
            &route_scope,
            Ok(Some(vec![FileHandle::from_bytes("route.txt", b"x".to_vec())])),
        );
        assert_eq!(app.composer_files().len(), 2);

        // New conversation: a project change while the picker is open drops the result.
        app.open_new_conversation();
        let project_scope = app.attachment_picker_scope();
        app.select_project(&second);
        app.finish_attachment_picker(
            &project_scope,
            Ok(Some(vec![FileHandle::from_bytes("launch.txt", b"x".to_vec())])),
        );
        assert!(app.composer_files().is_empty());
        app.select_project(&first);
        assert!(app.composer_files().is_empty());
        let project_scope = app.attachment_picker_scope();
        app.shell.launch_pending = true;
        app.finish_attachment_picker(
            &project_scope,
            Ok(Some(vec![FileHandle::from_bytes("late.txt", b"x".to_vec())])),
        );
        assert!(
            app.composer_files().is_empty(),
            "launched composer ignores late picks"
        );
        app.shell.launch_pending = false;

        // Bots: switching bots while the picker is open drops the result.
        app.select_bot("assistant");
        let bot_scope = app.attachment_picker_scope();
        app.select_bot("catwalk");
        app.finish_attachment_picker(
            &bot_scope,
            Ok(Some(vec![FileHandle::from_bytes("bot.txt", b"x".to_vec())])),
        );
        assert!(app.composer_files().is_empty());
        app.select_bot("assistant");
        assert!(app.composer_files().is_empty());
        assert!(app.composer_takes_attachments(), "demo bot accepts attachments");
        app.conn = ConnState::Live;
        assert!(app.bot_observing(), "bot without control observes");
        assert!(!app.composer_takes_attachments(), "observing bot refuses attachments");
        app.conn = ConnState::Demo;
        app.bots.bots.iter_mut().find(|b| b.id == "assistant").unwrap().enabled = false;
        assert!(!app.composer_takes_attachments(), "disabled bot refuses attachments");

        // Sign-out and disconnects invalidate an open picker even after reconnecting.
        let mut linked = AppState::demo();
        let mut tx = rune::Tx::default();
        let stale = linked.attachment_picker_scope();
        linked.on_net_event(
            crate::net::NetEvent::Disconnected {
                reason: "lost".into(),
            },
            &mut tx,
        );
        assert_ne!(linked.attachment_picker_epoch, stale.epoch);
        linked.conn = ConnState::Demo;
        linked.conversation.observing = false;
        linked.finish_attachment_picker(
            &stale,
            Ok(Some(vec![FileHandle::from_bytes("stale.txt", b"x".to_vec())])),
        );
        assert!(
            linked.composer_files().is_empty(),
            "reconnected draft ignores old picker"
        );
        let stale = linked.attachment_picker_scope();
        linked.on_net_event(
            crate::net::NetEvent::AuthRequired {
                detail: "Sign in again".into(),
            },
            &mut tx,
        );
        assert_ne!(linked.attachment_picker_epoch, stale.epoch);
        assert_eq!(
            attachment_picker_error("timed out"),
            "The file picker timed out. Try again."
        );
        assert_eq!(
            attachment_picker_error("not supported"),
            "File picker isn't available in this build. Update Patterm, then try again."
        );
        assert_eq!(attachment_picker_error("something else"), picker_generic_error());
        if cfg!(target_os = "linux") {
            assert!(picker_generic_error().contains("desktop portal"));
        } else {
            assert!(!picker_generic_error().contains("portal"));
            assert!(!picker_unavailable_error().contains("portal"));
        }
    }

    fn chip(name: &str, size: Option<u64>) -> ComposerAttachment {
        ComposerAttachment {
            id: "a".into(),
            name: name.into(),
            mime: attachment_mime(name),
            size,
            status: AttachmentStatus::Ready,
            path: None,
            route: None,
            upload_token: 0,
            file: None,
            thumbnail: None,
        }
    }

    #[test]
    fn mime_follows_the_extension_like_integrated_composer() {
        let cases = [
            (
                "brief.docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
            ("notes.ODT", "application/vnd.oasis.opendocument.text"),
            ("letter.rtf", "application/rtf"),
            ("clip.mp4", "video/mp4"),
            ("clip.m4v", "video/mp4"),
            ("clip.MOV", "video/quicktime"),
            ("clip.webm", "video/webm"),
            ("readme.markdown", "text/markdown"),
            ("readme.md", "text/markdown"),
            ("shot.jpg", "image/jpeg"),
            ("config.yml", "application/yaml"),
            ("Makefile", "application/octet-stream"),
            (".env", "application/octet-stream"),
            ("main.rs", "application/octet-stream"),
        ];
        for (name, mime) in cases {
            assert_eq!(attachment_mime(name), mime, "{name}");
        }
        assert!(is_video_mime("video/mp4"));
        assert!(is_video_mime("video/quicktime"));
        assert!(is_video_mime("video/webm"));
        assert!(!is_video_mime("video/x-matroska"));
        assert!(!is_video_mime("image/png"));
    }

    #[test]
    fn large_file_upload_limits() {
        assert!(!attachment_too_large(None));
        assert!(!attachment_too_large(Some(11 * 1024 * 1024)));
        assert!(!attachment_too_large(Some(256 * 1024 * 1024)));
        assert!(attachment_too_large(Some(256 * 1024 * 1024 + 1)));
    }

    #[test]
    fn refusals_read_message_or_error() {
        assert_eq!(
            http_error_message(r#"{"message":"Legacy .doc files are not supported"}"#).as_deref(),
            Some("Legacy .doc files are not supported")
        );
        assert_eq!(
            http_error_message(r#"{"error":"Video is larger than 100 MiB"}"#).as_deref(),
            Some("Video is larger than 100 MiB")
        );
        assert_eq!(
            http_error_message(r#"{"message":"first","error":"second"}"#).as_deref(),
            Some("first")
        );
        assert_eq!(http_error_message("<html>"), None);
        assert_eq!(http_error_message(r#"{"ok":false}"#), None);
    }

    #[test]
    fn file_chips_say_when_the_agent_gets_the_path() {
        assert_eq!(
            chip("bundle.ZIP", Some(2048)).subtitle(false),
            "2 KiB · agent gets its file path"
        );
        assert_eq!(
            chip("big.pdf", Some(11 * 1024 * 1024)).subtitle(false),
            "11.0 MiB · agent gets its file path"
        );
        assert_eq!(
            chip("clip.mp4", Some(2 * 1024 * 1024)).subtitle(false),
            "2.0 MiB · agent gets its file path"
        );
        assert_eq!(
            chip("clip.webm", None).subtitle(false),
            "Ready · agent gets its file path"
        );
        assert_eq!(chip("brief.docx", Some(2048)).subtitle(false), "2 KiB");
        let mut failed = chip("clip.mov", Some(1));
        failed.status = AttachmentStatus::Error(ATTACHMENT_TOO_LARGE.into());
        assert_eq!(failed.subtitle(false), ATTACHMENT_TOO_LARGE);
    }
}
