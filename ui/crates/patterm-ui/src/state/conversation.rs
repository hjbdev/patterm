//! Conversation subscription, interactive reply cards, optimistic sends, streaming events,
//! and tool formatting.

use std::collections::{HashMap, HashSet};

use patterm_protocol::agents::{
    AgentConversation, AgentSent, ConversationEvents, DeliveryOutcome, FormChoice,
    PermissionChoice, QueueAction,
};
use patterm_protocol::conversation::{
    Change, ControlOption, ControlSelector, Controls, NativeCommand, DeliveryStatus, FormConditionOp, FormField,
    FormFieldType, FormOption, FormRequest, Goal, GoalStatus, Message, MessageKind, Permission,
    Question, QuestionOption, QuestionRequest, QueueDelivery, QueuedMessage, Role, Snapshot,
    Task, TaskStatus, Tool, Usage, UsageLimit,
};
use patterm_protocol::notifications::CloseRequestDecision;
use rune::{FileDialogOptions, FileHandle, Key, KeyEvent, TextEdit, Tx};
use rune_kit::list_nav::{NavAction, NavPolicy};
use rune_kit::{ComboboxState, SelectState};
use serde_json::{Map, Value};

use super::types::{ChatRow, ConnState};
use super::{AppState, url_encode_component, uuid};
use crate::net::{NetClient, NetCommand};

/// Everything the conversation view needs that is not a transcript row: pending requests,
/// the queue, usage, tasks, the goal, composer selectors, and draft answers.
///
/// The snapshot is authoritative; drafts only hold what the owner is typing.
#[derive(Default)]
pub struct ConversationUiState {
    pub snapshot: Option<Snapshot>,
    /// Chosen labels per `request:question` key (radio choice or checked boxes).
    pub answers: HashMap<String, Vec<String>>,
    /// Free-text drafts per `request:field` key.
    pub drafts: HashMap<String, TextEdit>,
    pub reject_note: TextEdit,
    pub close_feedback: TextEdit,
    /// Send outcomes by message id: `None` while in flight, `Some(error)` once it failed.
    pub optimistic: HashMap<String, Option<String>>,
    pub task_shelf_open: bool,
    pub usage_open: bool,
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

/// Kind of entity offered in the inline `@` mention popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MentionKind {
    Worktree,
    Process,
    Agent(String),
}

/// One candidate row in the inline `@` mention popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionCandidate {
    pub id: String,
    /// The label inserted into the pill, including its leading `@`.
    pub label: String,
    pub detail: Option<String>,
    pub kind: MentionKind,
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
        self.snapshot
            .as_ref()
            .map(|s| s.permissions.as_slice())
            .unwrap_or_default()
    }

    pub fn questions(&self) -> &[QuestionRequest] {
        self.snapshot
            .as_ref()
            .map(|s| s.questions.as_slice())
            .unwrap_or_default()
    }

    pub fn forms(&self) -> &[FormRequest] {
        self.snapshot
            .as_ref()
            .map(|s| s.forms.as_slice())
            .unwrap_or_default()
    }

    pub fn queue(&self) -> &[QueuedMessage] {
        self.snapshot
            .as_ref()
            .map(|s| s.queue.as_slice())
            .unwrap_or_default()
    }

    pub fn tasks(&self) -> &[Task] {
        self.snapshot
            .as_ref()
            .map(|s| s.tasks.as_slice())
            .unwrap_or_default()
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

    /// The one-line detail for `state`, when the snapshot's status still matches it.
    pub fn state_detail(&self, state: &str) -> Option<String> {
        let fallback = match state {
            "permission" => Some("Waiting for approval".to_owned()),
            "question" => Some("Waiting for an answer".to_owned()),
            _ => None,
        };
        let Some(snapshot) = self.snapshot.as_ref() else {
            return fallback;
        };
        let matches = match state {
            "working" => snapshot.status == DeliveryStatus::Working,
            "permission" => snapshot.status == DeliveryStatus::Permission,
            "question" => snapshot.status == DeliveryStatus::Question,
            "error" => snapshot.status == DeliveryStatus::Error,
            _ => false,
        };
        if matches {
            snapshot.status_detail.clone().or(fallback)
        } else {
            fallback
        }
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
        self.answers
            .get(key)
            .is_some_and(|chosen| chosen.iter().any(|l| l == label))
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
                FormFieldType::String | FormFieldType::External => {
                    Value::String(self.custom_text(&key).to_owned())
                }
                FormFieldType::Number => self
                    .custom_text(&key)
                    .parse::<f64>()
                    .map(|n| Value::from(n))
                    .unwrap_or(Value::Null),
                FormFieldType::Integer => self
                    .custom_text(&key)
                    .parse::<i64>()
                    .map(Value::from)
                    .unwrap_or(Value::Null),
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

    /// The `@` query the composer's caret sits in, lowercased, when there is one.
    pub fn composer_mention_query(&self) -> Option<String> {
        let text = &self.composer.text;
        let caret = self.composer.focus.min(text.len());
        if !text.is_char_boundary(caret) {
            return None;
        }
        let token = text[..caret]
            .rsplit(char::is_whitespace)
            .next()
            .unwrap_or("");
        let query = token.strip_prefix('@')?;
        query
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '/' | '.' | ':'))
            .then(|| query.to_lowercase())
    }

    /// Replace the typed `@query` with a mention pill for `label`, and continue typing after it.
    pub fn complete_mention(&mut self, id: &str, label: &str) {
        let text = &self.composer.text;
        let caret = self.composer.focus.min(text.len());
        if !text.is_char_boundary(caret) {
            return;
        }
        let head = &text[..caret];
        let token = head.rsplit(char::is_whitespace).next().unwrap_or("");
        if token.starts_with('@') {
            let start = caret - token.len();
            self.composer.replace_with_pill(start..caret, id, label);
        } else {
            let needs_space = !text.is_empty() && !text.ends_with(' ');
            if needs_space {
                self.composer.insert(" ");
            }
            self.composer.insert_pill(id, label);
        }
        self.composer.insert(" ");
        self.composer.anchor = self.composer.focus;
        self.conversation.mention_active = 0;
        self.conversation.mention_dismissed_query = None;
    }

    /// The active `@` mention query when the popup should be shown (returns `None` when the
    /// user explicitly dismissed the popup for the current query via Escape or outside press).
    pub fn active_mention_query(&self) -> Option<String> {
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
    }

    /// Dismiss the inline `@` mention popup for the current `@query` token.
    pub fn dismiss_mentions(&mut self) {
        self.conversation.mention_dismissed_query = self.composer_mention_query();
        self.conversation.mention_active = 0;
    }

    /// Filtered mention candidates for the current project and composer `@query`.
    pub fn mention_candidates(&self) -> Vec<MentionCandidate> {
        let Some(query) = self.active_mention_query() else {
            return Vec::new();
        };
        let project = self.selected_project_id.as_deref();
        let matches = |haystack: &str| query.is_empty() || haystack.to_lowercase().contains(&query);

        let mut entries = Vec::new();
        for worktree in self
            .worktrees
            .iter()
            .filter(|w| project.is_none_or(|id| w.project_id == id))
            .filter(|w| matches(&w.branch))
        {
            entries.push(MentionCandidate {
                id: format!("wt:{}", worktree.id),
                label: format!("@{}", worktree.branch),
                detail: Some(worktree.path.clone()),
                kind: MentionKind::Worktree,
            });
        }
        for process in self
            .processes
            .iter()
            .filter(|p| project.is_none_or(|id| p.project_id == id))
            .filter(|p| matches(&p.name) || matches(&p.command))
        {
            entries.push(MentionCandidate {
                id: format!("proc:{}", process.id),
                label: format!("@{}", process.name),
                detail: (!process.command.is_empty()).then(|| process.command.clone()),
                kind: MentionKind::Process,
            });
        }
        for session in self
            .sessions
            .iter()
            .filter(|sess| project.is_none_or(|id| sess.project_id == id))
            .filter(|sess| matches(&sess.title))
        {
            entries.push(MentionCandidate {
                id: format!("agent:{}", session.id),
                label: format!("@{}", mention_slug(&session.title)),
                detail: Some(session.harness.clone()),
                kind: MentionKind::Agent(session.harness.clone()),
            });
        }
        entries.truncate(12);
        entries
    }

    /// Keyboard handler attached to the composer `TextArea::on_key_preview`: drives Up/Down,
    /// Ctrl+N/P, PageUp/PageDown, Tab/Enter, and Escape when the inline `@` mention popup is open.
    pub fn handle_composer_mention_key(&mut self, ev: &KeyEvent) -> bool {
        if self.active_mention_query().is_none() {
            return false;
        }
        let entries = self.mention_candidates();
        let no_mods = !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd && !ev.mods.logo && !ev.mods.shift;
        if ev.key == Key::Tab && no_mods {
            let Some(entry) = entries
                .get(self.conversation.mention_active.min(entries.len().saturating_sub(1)))
            else {
                return false;
            };
            self.complete_mention(&entry.id, &entry.label);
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
                self.complete_mention(&entry.id, &entry.label);
                true
            }
            _ => false,
        }
    }

    pub fn send_chat_message(&mut self) {
        let raw = self.composer.text.trim().to_owned();
        if raw.is_empty() && self.conversation.attachments.is_empty() {
            return;
        }
        // Like Vue's `canSend`: uploads must finish, and failed or remote files come off first.
        if self.attachments_block_send().is_some() {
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

        self.next_msg_seq += 1;
        let message_id = uuid::new_v4();

        // The sent row shows at once, pending until the harness accepts it.
        self.messages.push(ChatRow {
            id: message_id.clone(),
            role: Role::User,
            kind: MessageKind::Text,
            title: None,
            text: raw.clone(),
            tool_name: None,
            tool_target: None,
            tool_command: None,
            tool_failed: false,
            streaming: false,
        });

        self.conversation
            .sent_attachments
            .insert(message_id.clone(), attachments.clone());
        if !self.send_prompt(&message_id, &raw, attachments) {
            // Demo mode: there is no harness to answer, so accept it locally.
            self.conversation.optimistic.remove(&message_id);
        }
    }

    /// Resend a prompt whose send failed, reusing its message id: the host answers a repeated
    /// id instead of delivering the prompt twice.
    pub fn retry_send(&mut self, message_id: &str) {
        let Some(text) = self
            .messages
            .iter()
            .find(|row| row.id == message_id)
            .map(|row| row.text.clone())
        else {
            return;
        };
        self.conversation
            .optimistic
            .insert(message_id.to_owned(), None);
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
            title: None,
            text: "Also wire the close-request card and snooze banner.".into(),
            tool_name: None,
            tool_target: None,
            tool_command: None,
            tool_failed: false,
            streaming: false,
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
                "message_id": message_id,
                "text": text,
                "references": [],
                "attachments": attachments,
            }),
        )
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
        let sent = result
            .and_then(|value| serde_json::from_value::<AgentSent>(value.clone()).ok());
        match sent.map(|sent| sent.delivery) {
            Some(DeliveryOutcome::Accepted) | Some(DeliveryOutcome::Held) | None => {
                self.conversation.optimistic.remove(message_id);
            }
            Some(DeliveryOutcome::Dropped) => {
                self.conversation.optimistic.insert(
                    message_id.to_owned(),
                    Some("The agent dropped this prompt".into()),
                );
            }
            Some(DeliveryOutcome::Uncertain) => {
                self.conversation
                    .optimistic
                    .insert(message_id.to_owned(), Some("Delivery uncertain".into()));
            }
        }
    }

    pub(crate) fn on_agent_send_failed(&mut self, message_id: &str, error: String) {
        self.conversation
            .optimistic
            .insert(message_id.to_owned(), Some(error));
    }

    /// Stop the running turn.
    pub fn interrupt_agent(&mut self) {
        if !self.agent_rpc(
            "agent_interrupt".into(),
            "patterm:agent:interrupt",
            serde_json::json!({}),
        ) {
            self.conversation_status = "idle".into();
            for row in &mut self.messages {
                row.streaming = false;
            }
        }
    }

    pub fn reply_permission(&mut self, request_id: &str, choice: PermissionChoice) {
        let message = self.conversation.reject_note.text.trim().to_owned();
        let mut arguments = serde_json::json!({ "request_id": request_id, "reply": choice });
        if choice == PermissionChoice::Reject && !message.is_empty() {
            arguments["message"] = Value::String(message);
        }
        self.agent_rpc(
            format!("agent_permission:{request_id}"),
            "patterm:agent:permission",
            arguments,
        );
        if let Some(snapshot) = &mut self.conversation.snapshot {
            snapshot.permissions.retain(|p| p.id != request_id);
        }
    }

    pub fn reply_question(&mut self, request: &QuestionRequest) {
        let answers = self.conversation.question_answers(request);
        self.agent_rpc(
            format!("agent_question:{}", request.id),
            "patterm:agent:question",
            serde_json::json!({ "request_id": request.id, "answers": answers }),
        );
        if let Some(snapshot) = &mut self.conversation.snapshot {
            snapshot.questions.retain(|q| q.id != request.id);
        }
        for question in &request.questions {
            let key = answer_key(&request.id, &question.key);
            self.conversation.answers.remove(&key);
            self.conversation.drafts.remove(&key);
            self.conversation.question_other.remove(&key);
        }
        self.conversation.question_step.remove(&request.id);
        self.conversation.question_attempted.remove(&request.id);
    }

    pub fn reply_form(&mut self, form: &FormRequest, action: FormChoice) {
        let answer = self.conversation.form_answer(form);
        self.agent_rpc(
            format!("agent_form:{}", form.id),
            "patterm:agent:form",
            serde_json::json!({ "form_id": form.id, "answer": answer, "action": action }),
        );
        if let Some(snapshot) = &mut self.conversation.snapshot {
            snapshot.forms.retain(|f| f.id != form.id);
        }
        for field in &form.fields {
            let key = field_key(&form.id, &field.key);
            self.conversation.answers.remove(&key);
            self.conversation.drafts.remove(&key);
        }
    }

    pub fn answer_close_request(&mut self, decision: CloseRequestDecision) {
        let feedback = self.conversation.close_feedback.text.trim().to_owned();
        let mut arguments = serde_json::json!({ "decision": decision });
        if decision == CloseRequestDecision::KeepOpen && !feedback.is_empty() {
            arguments["feedback"] = Value::String(feedback);
        }
        self.agent_rpc(
            "agent_close_answer".into(),
            "patterm:agent:close-answer",
            arguments,
        );
        if let Some(session_id) = self.selected_session_id.clone() {
            if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                session.close_request = None;
            }
        }
        self.conversation.close_feedback = TextEdit::new("");
    }

    /// Wake a snoozed agent, or dismiss the reminder it woke with.
    ///
    /// Waking is an HTTP `DELETE /api/processes/{id}/snooze`; the browser transport has no
    /// write-verb path yet, so this clears the marker locally until that lands.
    pub fn wake_agent(&mut self) {
        if let Some(session_id) = self.selected_session_id.clone() {
            if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                session.snooze = None;
            }
        }
    }

    pub fn update_queue(&mut self, message_id: &str, action: QueueAction) {
        self.agent_rpc(
            format!("agent_queue:{message_id}"),
            "patterm:agent:queue",
            serde_json::json!({ "message_id": message_id, "action": action }),
        );
        if let Some(snapshot) = &mut self.conversation.snapshot {
            match action {
                QueueAction::Cancel => snapshot.queue.retain(|q| q.id != message_id),
                QueueAction::Steer => {
                    if let Some(entry) = snapshot.queue.iter_mut().find(|q| q.id == message_id) {
                        entry.delivery = QueueDelivery::Steer;
                    }
                }
            }
        }
    }

    pub fn stop_task(&mut self, task_id: &str) {
        self.agent_rpc(
            format!("agent_task_stop:{task_id}"),
            "patterm:agent:task-stop",
            serde_json::json!({ "task_id": task_id }),
        );
        if let Some(snapshot) = &mut self.conversation.snapshot {
            if let Some(task) = snapshot.tasks.iter_mut().find(|t| t.id == task_id) {
                task.status = TaskStatus::Stopped;
                task.stoppable = false;
            }
        }
    }

    pub fn configure_selector(&mut self, selector: &str, value: &str) {
        self.agent_rpc(
            format!("agent_configure:{selector}"),
            "patterm:agent:configure",
            serde_json::json!({ "selector": selector, "value": value }),
        );
        if let Some(snapshot) = &mut self.conversation.snapshot {
            if let Some(control) = snapshot
                .controls
                .selectors
                .iter_mut()
                .find(|s| s.id == selector)
            {
                control.value = value.to_owned();
            }
        }
        self.conversation.close_all_pickers();
    }

    pub(crate) fn fetch_and_subscribe_agent(&mut self, net: NetClient, proc_id: &str) {
        if self.subscribed_agent_process.as_deref() == Some(proc_id) {
            return;
        }
        self.messages.clear();
        self.expanded_rows.clear();
        self.conversation = ConversationUiState::default();
        self.conversation_loading = true;
        self.conversation_error = None;
        if let Some(prev) = self.subscribed_agent_process.take() {
            net.send(NetCommand::Rpc {
                id: format!("agent_unsub:{prev}"),
                tool: "patterm:agent:subscribe".into(),
                arguments: serde_json::json!({
                    "process_id": prev,
                    "subscribed": false,
                }),
            });
        }
        self.subscribed_agent_process = Some(proc_id.to_owned());
        net.send(NetCommand::HttpGet {
            id: format!("conv:{proc_id}"),
            path: format!("/api/agents/{}/conversation", url_encode_component(proc_id)),
        });
        net.send(NetCommand::Rpc {
            id: format!("agent_sub:{proc_id}"),
            tool: "patterm:agent:subscribe".into(),
            arguments: serde_json::json!({
                "process_id": proc_id,
                "subscribed": true,
                "snapshot": false,
            }),
        });
    }

    pub(crate) fn apply_conversation(&mut self, conv: AgentConversation) {
        if self.active_agent_process_id() != Some(&conv.process_id) {
            return;
        }
        self.conversation_loading = false;
        self.conversation_error = None;
        self.conversation_status = status_key(conv.snapshot.status);
        let streaming = matches!(conv.snapshot.status, DeliveryStatus::Working);

        // A native row that carries one of our client ids replaces its optimistic row.
        let native_client_ids: HashSet<String> = conv
            .snapshot
            .messages
            .iter()
            .filter_map(|m| m.client_message_id.clone())
            .collect();
        let pending_rows: Vec<ChatRow> = self
            .messages
            .drain(..)
            .filter(|row| {
                self.conversation.optimistic.contains_key(&row.id)
                    && !native_client_ids.contains(&row.id)
            })
            .collect();
        for id in &native_client_ids {
            self.conversation.optimistic.remove(id);
        }

        self.conversation.notifies = conv
            .snapshot
            .messages
            .iter()
            .filter_map(notify_request)
            .collect();

        let len = conv.snapshot.messages.len();
        self.messages = conv
            .snapshot
            .messages
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, m)| chat_row_from_message(m, streaming && i + 1 == len))
            .collect();
        // Prompts the harness hasn't echoed yet stay visible, still pending or failed.
        self.messages.extend(pending_rows);

        self.conversation.snapshot = Some(conv.snapshot);
    }

    pub(crate) fn apply_conversation_events(&mut self, events: ConversationEvents) {
        if self.active_agent_process_id() != Some(&events.process_id) {
            return;
        }
        let mut needs_snapshot = false;
        for ev in events.events {
            match ev.change {
                Change::Replace { message } => {
                    // The native echo of an optimistically sent prompt replaces it.
                    if let Some(client_id) = message.client_message_id.clone() {
                        self.messages.retain(|r| r.id != client_id);
                        self.conversation.optimistic.remove(&client_id);
                    }
                    self.conversation.track_notify(&message);
                    let row = chat_row_from_message(*message, false);
                    if let Some(existing) = self.messages.iter_mut().find(|r| r.id == row.id) {
                        *existing = row;
                    } else {
                        self.messages.push(row);
                    }
                }
                Change::Append {
                    id,
                    delta,
                    message_kind,
                    ..
                } => {
                    if let Some(existing) = self.messages.iter_mut().find(|r| r.id == id) {
                        existing.text.push_str(&delta);
                        existing.streaming = true;
                    } else {
                        self.messages.push(ChatRow {
                            id,
                            role: Role::Assistant,
                            kind: message_kind.unwrap_or(MessageKind::Text),
                            title: None,
                            text: delta,
                            tool_name: None,
                            tool_target: None,
                            tool_command: None,
                            tool_failed: false,
                            streaming: true,
                        });
                    }
                }
                Change::Status { status, detail } => {
                    self.conversation_status = status_key(status);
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

        // Pending requests, the queue, the goal and tasks changed: read a fresh snapshot.
        if needs_snapshot {
            if let (Some(net), Some(proc_id)) = (
                self.net.clone(),
                self.active_agent_process_id().map(str::to_owned),
            ) {
                if self.conn == ConnState::Live {
                    net.send(NetCommand::HttpGet {
                        id: format!("conv:{proc_id}"),
                        path: format!(
                            "/api/agents/{}/conversation",
                            url_encode_component(&proc_id)
                        ),
                    });
                }
            }
        }
    }
}

fn status_key(status: DeliveryStatus) -> String {
    format!("{status:?}").to_lowercase()
}

/// A mention label from a session title: lowercase, spaces to hyphens, no punctuation.
fn mention_slug(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    for ch in title.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

fn chat_row_from_message(m: Message, streaming: bool) -> ChatRow {
    let mut title = m.title;
    let mut text = m.text;
    let mut tool_name = None;
    let mut tool_target = None;
    let mut tool_command = None;
    let mut tool_failed = false;

    if let Some(tool) = m.tool {
        let (label, target, cmd, output, failed) = classify_tool(&tool);
        tool_name = Some(tool.name);
        if title.is_none() {
            title = Some(label);
        }
        tool_target = target;
        tool_command = cmd;
        tool_failed = failed;
        if text.trim().is_empty() {
            if let Some(out) = output {
                text = out;
            }
        }
    }

    ChatRow {
        id: m.id,
        role: m.role,
        kind: m.kind,
        title,
        text,
        tool_name,
        tool_target,
        tool_command,
        tool_failed,
        streaming,
    }
}

fn json_str<'a>(val: &'a Value, keys: &[&str]) -> Option<&'a str> {
    let obj = val.as_object()?;
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s.trim());
            }
        }
    }
    None
}

fn classify_tool(tool: &Tool) -> (String, Option<String>, Option<String>, Option<String>, bool) {
    let lower = tool.name.to_ascii_lowercase();
    let input = tool.input.as_ref().unwrap_or(&Value::Null);
    let state = tool.state.as_ref().unwrap_or(&Value::Null);
    let result = tool.result.as_ref().unwrap_or(&Value::Null);

    let cmd = json_str(input, &["commandLine", "CommandLine", "command", "cmd"]).map(str::to_owned);
    let path = json_str(
        input,
        &["path", "Path", "file_path", "filePath", "target_file", "uri"],
    )
    .map(shorten_path);
    let query = json_str(input, &["pattern", "query", "Query", "Pattern"]).map(str::to_owned);

    let title = if lower.contains("run_command") || lower == "bash" || lower.contains("shell") {
        "Run".to_owned()
    } else if lower.contains("read_file") || lower == "read" || lower == "view_file" {
        "Read".to_owned()
    } else if lower.contains("edit_file")
        || lower == "edit"
        || lower.contains("write_file")
        || lower == "write"
    {
        "Edit".to_owned()
    } else if lower.contains("grep")
        || lower.contains("search")
        || lower == "glob"
        || lower.contains("find")
    {
        "Search".to_owned()
    } else if let (Some(srv), Some(t)) = (&tool.server, &tool.tool) {
        format!("{srv}.{t}")
    } else {
        tool.name.clone()
    };

    let target = cmd.clone().or(path).or(query);
    let output = json_str(
        result,
        &["output", "stdout", "stderr", "text", "error", "message"],
    )
    .or_else(|| json_str(state, &["output", "stdout", "stderr", "error"]))
    .map(str::to_owned);
    let failed = json_str(state, &["status"]) == Some("error")
        || json_str(state, &["status"]) == Some("failed")
        || json_str(result, &["error"]).is_some();

    (title, target, cmd, output, failed)
}

fn shorten_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 3 {
        path.to_owned()
    } else {
        parts[parts.len() - 3..].join("/")
    }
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
                                description: Some("Prompt cards, queue shelf and usage meter.".into()),
                            },
                            QuestionOption {
                                label: "Transcript".into(),
                                description: Some("Tool groups, streaming rows and copy buttons.".into()),
                            },
                            QuestionOption {
                                label: "Mobile".into(),
                                description: Some("Phone composer and bottom-sheet pickers.".into()),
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
                detail: Some("The agent found a local MCP server that offers parity fixtures.".into()),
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
                    id: "task_demo_1".into(),
                    label: "Review composer parity".into(),
                    kind: Some("subagent".into()),
                    status: TaskStatus::Running,
                    detail: Some("Reading IntegratedComposer.vue".into()),
                    stoppable: true,
                    stops_all: false,
                },
                Task {
                    id: "task_demo_2".into(),
                    label: "mbx check --target wasm32".into(),
                    kind: Some("local_bash".into()),
                    status: TaskStatus::Running,
                    detail: Some("Compiling patterm-ui".into()),
                    stoppable: true,
                    stops_all: true,
                },
                Task {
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
                    reason: Some("Waits behind the running turn".into()),
                    error: None,
                    created_at: Some("2026-12-08T17:03:41Z".into()),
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
        state
            .answers
            .insert(answer_key("q_demo_1", "target"), vec!["Desktop".into()]);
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
        state
            .answers
            .insert("form_demo_1:stream".into(), vec!["true".into()]);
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
                file: None,
            }
        };
        vec![
            chip("att_demo_1", "screenshot.png", Some(253_952), AttachmentStatus::Ready),
            chip("att_demo_2", "design-notes.pdf", None, AttachmentStatus::Uploading),
            chip(
                "att_demo_3",
                "trace.zip",
                Some(26_214_400),
                AttachmentStatus::Error("File is larger than 10 MiB".into()),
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
                    label: format!("{} effort", title_case(value)),
                    description: None,
                })
                .collect(),
        },
    ]
}

fn title_case(value: &str) -> String {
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
        let boundary = name[..index]
            .chars()
            .last()
            .is_some_and(|ch| !ch.is_ascii_alphanumeric());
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
        if self.conversation.commands().is_empty() {
            return None;
        }
        let query = self.composer_slash_query()?;
        (self.conversation.slash_dismissed_query.as_deref() != Some(query.as_str()))
            .then_some(query)
    }

    pub fn slash_candidates(&self) -> Vec<NativeCommand> {
        match self.active_slash_query() {
            Some(query) => rank_commands(self.conversation.commands(), &query),
            None => Vec::new(),
        }
    }

    /// Native commands go to the harness as text: the draft becomes `/name ` with the caret
    /// at its end, which also closes the menu.
    pub fn complete_slash(&mut self, name: &str) {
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

    /// `TextArea::on_key_preview` for the `/` menu: Up/Down, Tab/Enter complete, Escape closes.
    pub fn handle_composer_slash_key(&mut self, ev: &KeyEvent) -> bool {
        if self.active_slash_query().is_none() {
            return false;
        }
        let entries = self.slash_candidates();
        let active = self
            .conversation
            .slash_active
            .min(entries.len().saturating_sub(1));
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

/// The server's upload cap (`patterm-server` `MAX_UPLOAD_BYTES`).
pub const MAX_ATTACHMENT_BYTES: u64 = 10 * 1024 * 1024;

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
    /// Kept so a failed upload can be retried.
    pub file: Option<FileHandle>,
}

impl ComposerAttachment {
    pub fn image(&self) -> bool {
        self.mime.starts_with("image/")
    }

    /// Stored for an agent other than the one this composer talks to, such as one on a
    /// paired host: it cannot be sent from here.
    pub fn remote(&self, active_process: Option<&str>) -> bool {
        self.route
            .as_deref()
            .is_some_and(|route| Some(route) != active_process)
    }

    /// The chip's 10px subtitle.
    pub fn subtitle(&self, remote: bool) -> String {
        if remote {
            return "On another machine: choose its project or attach again".into();
        }
        match &self.status {
            AttachmentStatus::Uploading => "Uploading…".into(),
            AttachmentStatus::Error(error) => error.clone(),
            AttachmentStatus::Ready => self.size.map(format_bytes).unwrap_or_else(|| "Ready".into()),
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

/// A MIME type from the file name, for the send payload.
pub fn attachment_mime(name: &str) -> String {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "md" | "markdown" => "text/markdown",
        "txt" | "log" | "csv" | "rs" | "ts" | "js" | "vue" | "toml" | "yaml" | "yml" => {
            "text/plain"
        }
        _ => "application/octet-stream",
    }
    .to_owned()
}

impl AppState {
    /// Opens the platform file picker (`<input type="file">` on the web).
    pub fn pick_attachments(&mut self, tx: &mut Tx) {
        let options = FileDialogOptions {
            title: "Attach files".into(),
            ..FileDialogOptions::default()
        };
        tx.pick_files(options, |st: &mut AppState, result, _tx| {
            if let Ok(Some(handles)) = result {
                for handle in handles {
                    st.add_attachment(handle);
                }
            }
        });
    }

    pub fn add_attachment(&mut self, file: FileHandle) {
        let id = uuid::new_v4();
        let name = file.name().to_owned();
        let size = file.size();
        let mime = file
            .mime()
            .map(str::to_owned)
            .unwrap_or_else(|| attachment_mime(&name));
        let too_large = size.is_some_and(|bytes| bytes > MAX_ATTACHMENT_BYTES);
        self.conversation.attachments.push(ComposerAttachment {
            id: id.clone(),
            name,
            mime,
            size,
            status: if too_large {
                AttachmentStatus::Error("File is larger than 10 MiB".into())
            } else {
                AttachmentStatus::Uploading
            },
            path: None,
            route: self.active_agent_process_id().map(str::to_owned),
            file: Some(file),
        });
        if !too_large {
            self.upload_attachment(&id);
        }
    }

    fn upload_attachment(&mut self, id: &str) {
        let process = self.active_agent_process_id().map(str::to_owned);
        let live = self.conn == ConnState::Live;
        let net = self.net.clone();
        let Some(attachment) = self.conversation.attachments.iter_mut().find(|a| a.id == id) else {
            return;
        };
        let (Some(net), true, Some(file)) = (net, live, attachment.file.clone()) else {
            // Offline (demo): there is no store to upload to, so the file is ready locally.
            attachment.status = AttachmentStatus::Ready;
            return;
        };
        attachment.status = AttachmentStatus::Uploading;
        let mut path = format!("/api/upload?name={}", url_encode_component(&attachment.name));
        if let Some(process) = &process {
            path.push_str(&format!("&process_id={}", url_encode_component(process)));
        }
        net.send(NetCommand::HttpUpload {
            id: format!("upload:{id}"),
            path,
            file,
        });
    }

    pub fn retry_attachment(&mut self, id: &str) {
        if self
            .conversation
            .attachments
            .iter()
            .any(|a| a.id == id && a.file.is_some())
        {
            self.upload_attachment(id);
        }
    }

    pub fn remove_attachment(&mut self, id: &str) {
        self.conversation.attachments.retain(|a| a.id != id);
    }

    /// `POST /api/upload` answered with `{ path }`, or failed.
    pub(crate) fn on_upload_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(attachment) = self.conversation.attachments.iter_mut().find(|a| a.id == id) else {
            return;
        };
        let path = result
            .as_ref()
            .and_then(|v| v.get("path"))
            .and_then(Value::as_str);
        match (ok, path) {
            (true, Some(path)) => {
                attachment.path = Some(path.to_owned());
                attachment.status = AttachmentStatus::Ready;
            }
            _ => {
                attachment.status = AttachmentStatus::Error(
                    error.unwrap_or_else(|| "The upload failed".into()),
                );
            }
        }
    }

    /// Why Send is blocked by the attachments, if it is.
    pub fn attachments_block_send(&self) -> Option<&'static str> {
        let active = self.active_agent_process_id();
        let attachments = &self.conversation.attachments;
        if attachments
            .iter()
            .any(|a| a.status == AttachmentStatus::Uploading)
        {
            return Some("Wait for attachments to finish uploading");
        }
        if attachments
            .iter()
            .any(|a| matches!(a.status, AttachmentStatus::Error(_)) || a.remote(active))
        {
            return Some("Remove failed attachments first");
        }
        None
    }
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
    selector
        .options
        .iter()
        .filter(|option| option.value != DEFAULT_LEVEL)
        .collect()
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
        let Some(selector) = self
            .conversation
            .selectors()
            .iter()
            .find(|s| s.id == selector_id)
            .cloned()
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
            self.conversation
                .drawer
                .dragging
                .insert(selector_id.to_owned(), index);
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
        self.conversation
            .question_step
            .insert(request_id.to_owned(), step);
    }

    /// Send, or show the first unanswered question instead.
    pub fn question_send(&mut self, request: &QuestionRequest) {
        let unanswered = request
            .questions
            .iter()
            .position(|q| !self.conversation.ready(request, q));
        match unanswered {
            None => {
                self.conversation.question_attempted.remove(&request.id);
                self.reply_question(request);
            }
            Some(index) => {
                self.question_go(&request.id, index);
                self.conversation
                    .question_attempted
                    .insert(request.id.clone());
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
        at.get(11..16)
            .filter(|t| t.as_bytes().get(2) == Some(&b':'))
            .map(str::to_owned)
    }
}

/// The `notify_user` request a tool message carries, if it is one.
pub fn notify_request(message: &Message) -> Option<NotifyRequest> {
    let tool = message.tool.as_ref()?;
    let is_notify = tool.name.ends_with("notify_user")
        || tool.tool.as_deref() == Some("notify_user");
    if !is_notify {
        return None;
    }
    let input = tool.input.as_ref().map(unwrap_tool_args);
    let field = |key: &str| {
        input
            .and_then(|args| args.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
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
            map.get("content")
                .or_else(|| map.get("output"))
                .and_then(output_status)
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

    /// Requests the owner has not acknowledged yet.
    pub fn visible_notifies(&self) -> impl Iterator<Item = &NotifyRequest> {
        self.notifies
            .iter()
            .filter(|n| !self.notify_dismissed.contains(&n.id))
    }

    pub fn dismiss_notify(&mut self, id: &str) {
        self.notify_dismissed.insert(id.to_owned());
    }
}
