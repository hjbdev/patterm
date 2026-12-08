//! Conversation subscription, interactive reply cards, optimistic sends, streaming events,
//! and tool formatting.

use std::collections::{HashMap, HashSet};

use patterm_protocol::agents::{
    AgentConversation, AgentSent, ConversationEvents, DeliveryOutcome, FormChoice,
    PermissionChoice, QueueAction,
};
use patterm_protocol::conversation::{
    Change, ControlOption, ControlSelector, Controls, DeliveryStatus, FormConditionOp, FormField,
    FormFieldType, FormOption, FormRequest, Goal, GoalStatus, Message, MessageKind, Permission,
    Question, QuestionOption, QuestionRequest, QueueDelivery, QueuedMessage, Role, Snapshot,
    Task, TaskStatus, Tool, Usage, UsageLimit,
};
use patterm_protocol::notifications::CloseRequestDecision;
use rune::{Key, KeyEvent, TextEdit};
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
        if raw.is_empty() {
            return;
        }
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

        if !self.send_prompt(&message_id, &raw) {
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
        if !self.send_prompt(message_id, &text) {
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

    fn send_prompt(&self, message_id: &str, text: &str) -> bool {        self.agent_rpc(
            format!("agent_send:{message_id}"),
            "patterm:agent:send",
            serde_json::json!({
                "message_id": message_id,
                "text": text,
                "references": [],
                "attachments": [],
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
            Value::Null,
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
        }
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
                commands: Vec::new(),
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
        // Show the chosen state: two checked surfaces, as if already picked.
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
