//! Bots & Assistant state: the bot list, each bot's chat timeline (Bot Chat v2), optimistic
//! sends with retry, live presence, and the on-demand Work log.
//!
//! A bot's chat is its own `bot_messages` timeline (`GET /api/bots/{id}/messages`): what the
//! user and the bot said in Patterm, on Discord, and the voice call markers. Turns go out with
//! `patterm:bot:send` under a client UUID, so a retried send is stored and delivered once
//! (`botChat.ts`). Typing presence (`BotPresence`) alone spins the avatar ring and shows the
//! dots; background turns and helpers' work leave it still (`bots.ts` `botRows`). The bot's
//! agent transcript, tools and reasoning included, is read only for the Work log drawer.

use std::collections::{HashMap, HashSet};

use patterm_protocol::agents::{AgentConversation, ConversationEvents, FormChoice, PermissionChoice};
use patterm_protocol::bots::{
    ASSISTANT_BOT_ID, Bot, BotAvatar, BotAvatarKind, BotMessage as WireMessage, BotMessageChannel,
    BotMessageRole, BotPresence, BotPresenceCategory, BotPurview, BotRelayState, BotState,
    default_assistant_look,
};
use patterm_protocol::conversation::{
    Change, DeliveryStatus, FormConditionOp, FormField, FormFieldType, FormRequest, Message,
    MessageKind, Permission, Question, QuestionOption, QuestionRequest, Role, Snapshot,
};
use patterm_protocol::harnesses::{
    FaceColor, FaceEyes, FaceFinish, FaceHat, FaceIdle, FaceMarking, FaceMouth, FaceShape,
    ProfileLook,
};
use rune::TextEdit;
use serde_json::Value;

use super::conversation::{ConversationUiState, answer_key};
use super::types::{BotItem, BotSessionEntry, ChatRow, ConnState};
use super::{AppState, Tab, url_encode_component, uuid};
use crate::net::NetCommand;
use crate::voice::{self, SignalKind};

/// `localMessage`'s ID prefix: a row the server hasn't stored yet.
const LOCAL_PREFIX: &str = "local:";
/// `BotChat.vue` reads the timeline fifty messages at a time.
const PAGE_LIMIT: u32 = 50;
/// A send still waiting after this long says `Sending…` (`deliver`'s 700ms timer).
const SLOW_SEND_SECS: f64 = 0.7;

/// How an optimistic user turn stands against the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendState {
    Sent,
    Pending,
    Failed,
}

/// One row of a bot's chat timeline, with the delivery of a local send still on its way.
#[derive(Clone, Debug)]
pub struct BotMessage {
    pub message: WireMessage,
    pub send: SendState,
    /// A pending send has waited long enough to say `Sending…`.
    pub slow: bool,
    pub error: Option<String>,
    /// The poll clock when this send started waiting, once the poll has seen it.
    pending_since: Option<f64>,
}

impl BotMessage {
    fn stored(message: WireMessage) -> Self {
        Self {
            message,
            send: SendState::Sent,
            slow: false,
            error: None,
            pending_since: None,
        }
    }

    /// `localMessage`: the row shown the moment the user sends.
    fn local(bot_id: &str, client_id: &str, text: &str, created_at: String) -> Self {
        let mut metadata = serde_json::Map::new();
        metadata.insert(
            "clientMessageId".into(),
            Value::String(client_id.to_owned()),
        );
        Self {
            message: WireMessage {
                id: format!("{LOCAL_PREFIX}{client_id}"),
                bot_id: bot_id.to_owned(),
                role: BotMessageRole::User,
                channel: BotMessageChannel::Patterm,
                text: text.trim().to_owned(),
                metadata,
                session_id: None,
                turn_started_at: None,
                created_at,
            },
            send: SendState::Pending,
            slow: false,
            error: None,
            pending_since: None,
        }
    }

    /// `rowKey`: one key for the row's whole life, its client ID once it has one.
    pub fn key(&self) -> &str {
        client_message_id(&self.message).unwrap_or(&self.message.id)
    }

    pub fn client_id(&self) -> Option<&str> {
        client_message_id(&self.message)
    }

    pub fn is_local(&self) -> bool {
        self.message.id.starts_with(LOCAL_PREFIX)
    }

    /// A voice call marker (`role: event`, `channel: voice`), drawn as a centred pill.
    pub fn is_voice_marker(&self) -> bool {
        self.message.role == BotMessageRole::Event
            && self.message.channel == BotMessageChannel::Voice
    }

    /// The call is still on (`metadata.status === 'active'`).
    pub fn voice_active(&self) -> bool {
        self.message.metadata.get("status").and_then(Value::as_str) == Some("active")
    }

    pub fn is_discord(&self) -> bool {
        self.message.channel == BotMessageChannel::Discord
    }

    /// `attachmentNames`: each attachment's name, else its path's last part.
    pub fn attachment_names(&self) -> Vec<String> {
        let Some(list) = self
            .message
            .metadata
            .get("attachments")
            .and_then(Value::as_array)
        else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|item| {
                let entry = item.as_object()?;
                let name = entry.get("name").and_then(Value::as_str).map(str::trim);
                if let Some(name) = name.filter(|n| !n.is_empty()) {
                    return Some(name.to_owned());
                }
                let path = entry.get("path").and_then(Value::as_str).map(str::trim);
                if let Some(path) = path.filter(|p| !p.is_empty()) {
                    return Some(path.rsplit('/').next().unwrap_or(path).to_owned());
                }
                Some("Attachment".to_owned())
            })
            .collect()
    }
}

/// `clientMessageId`: the client's UUID kept in a message's metadata.
pub fn client_message_id(message: &WireMessage) -> Option<&str> {
    message
        .metadata
        .get("clientMessageId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// `upsertMessage`: a stored message over the same ID, over the local row with its client ID,
/// or at the end. Returns true when it was new.
fn upsert_message(rows: &mut Vec<BotMessage>, incoming: WireMessage) -> bool {
    let client = client_message_id(&incoming).map(str::to_owned);
    let index = rows.iter().position(|m| {
        m.message.id == incoming.id || (client.is_some() && m.client_id() == client.as_deref())
    });
    match index {
        Some(i) => {
            rows[i] = BotMessage::stored(incoming);
            false
        }
        None => {
            rows.push(BotMessage::stored(incoming));
            true
        }
    }
}

/// `confirmLocal`: the server's copy of the message sent with `client_id`, from the send's own
/// reply. A peer host that doesn't keep client IDs returns a copy without one, so this matches
/// on the ID the client sent; if the live event already added that copy, the local row goes.
fn confirm_local(rows: &mut Vec<BotMessage>, client_id: &str, stored: WireMessage) {
    let local = rows
        .iter()
        .position(|m| m.is_local() && m.client_id() == Some(client_id));
    let Some(local) = local else {
        upsert_message(rows, stored);
        return;
    };
    if client_message_id(&stored) == Some(client_id) {
        upsert_message(rows, stored);
    } else if rows.iter().any(|m| m.message.id == stored.id) {
        rows.remove(local);
    } else {
        let mut stored = stored;
        stored.metadata.insert(
            "clientMessageId".into(),
            Value::String(client_id.to_owned()),
        );
        rows[local] = BotMessage::stored(stored);
    }
}

/// `withLocalRows`: a fresh page from the server, keeping the rows still on their way to it.
fn with_local_rows(page: Vec<WireMessage>, current: &[BotMessage]) -> Vec<BotMessage> {
    let stored: HashSet<String> = page
        .iter()
        .filter_map(|m| client_message_id(m).map(str::to_owned))
        .collect();
    let mut rows: Vec<BotMessage> = page.into_iter().map(BotMessage::stored).collect();
    rows.extend(
        current
            .iter()
            .filter(|m| m.is_local() && !m.client_id().is_some_and(|id| stored.contains(id)))
            .cloned(),
    );
    rows
}

/// `loadOlder`: an earlier page goes in front, skipping anything already shown.
fn prepend_older(rows: &mut Vec<BotMessage>, older: Vec<WireMessage>) {
    let seen: HashSet<String> = rows.iter().map(|m| m.message.id.clone()).collect();
    let mut next: Vec<BotMessage> = older
        .into_iter()
        .filter(|m| !seen.contains(&m.id))
        .map(BotMessage::stored)
        .collect();
    next.append(rows);
    *rows = next;
}

/// A bot message, with an empty metadata map standing in when an older host leaves it out.
fn parse_wire_message(value: &Value) -> Option<WireMessage> {
    let mut value = value.clone();
    let object = value.as_object_mut()?;
    object
        .entry("metadata")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if object.get("metadata").is_some_and(Value::is_null) {
        object.insert("metadata".into(), Value::Object(serde_json::Map::new()));
    }
    serde_json::from_value(value).ok()
}

/// A `BotMessagesPage`, message by message, so one odd row never blanks the chat.
fn parse_page(value: &Value) -> Option<(Vec<WireMessage>, bool, Option<String>)> {
    let object = value.as_object()?;
    let messages = object
        .get("messages")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(parse_wire_message)
        .collect();
    let has_more = object
        .get("hasMore")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let next_before = object
        .get("nextBefore")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some((messages, has_more, next_before))
}

/// How far a bot's timeline has been read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimelinePage {
    pub loaded: bool,
    pub loading: bool,
    pub loading_older: bool,
    pub has_more: bool,
    pub next_before: Option<String>,
}

impl TimelinePage {
    /// `Load older messages` shows while the server says there is more before the first row.
    pub fn can_load_older(&self) -> bool {
        self.has_more && self.next_before.is_some()
    }
}

/// What a bot's voice call is doing, as its pane labels it (`VoicePhase` in
/// `assistantVoicePhase.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoicePhase {
    Connecting,
    Listening,
    Working,
    Muted,
    Ended,
    Failed,
}

impl VoicePhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting…",
            Self::Listening => "Listening",
            Self::Working => "Working",
            Self::Muted => "Muted",
            Self::Ended => "Voice ended",
            Self::Failed => "Voice stopped",
        }
    }

    /// One line so each state says what it means for the user.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Connecting => "Setting up the call",
            Self::Listening => "Go ahead, I’m listening",
            Self::Working => "Codex is on it",
            Self::Muted => "Your microphone is off",
            Self::Ended => "Start voice again from the header",
            Self::Failed => "",
        }
    }
}

/// How a call stands with the browser peer (`VoiceStatus` in `assistantVoice.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceStatus {
    Connecting,
    Connected,
    Ended,
    Failed,
}

impl VoiceStatus {
    pub fn ended(self) -> bool {
        matches!(self, Self::Ended | Self::Failed)
    }
}

/// One voice call the user started from the bot header. A session is single use:
/// retrying replaces it with a fresh call ID.
#[derive(Clone, Debug)]
pub struct VoiceCall {
    process_id: String,
    pub id: String,
    pub bot_id: String,
    pub status: VoiceStatus,
    /// A sentence under the status, from the peer, the server or the microphone.
    pub failure: String,
    pub muted: bool,
    /// The last spoken reply (`thread/realtime/transcript/done`).
    pub caption: String,
}

impl VoiceCall {
    fn new(id: String, bot_id: String, process_id: String) -> Self {
        Self {
            process_id,
            id,
            bot_id,
            status: VoiceStatus::Connecting,
            failure: String::new(),
            muted: false,
            caption: String::new(),
        }
    }

    /// The phase the pane shows, from the call and the bot's turn state.
    pub fn phase(&self, working: bool) -> VoicePhase {
        match self.status {
            VoiceStatus::Failed => VoicePhase::Failed,
            VoiceStatus::Ended => VoicePhase::Ended,
            VoiceStatus::Connecting => VoicePhase::Connecting,
            VoiceStatus::Connected if self.muted => VoicePhase::Muted,
            VoiceStatus::Connected if working => VoicePhase::Working,
            VoiceStatus::Connected => VoicePhase::Listening,
        }
    }

    /// Whether a settled server event names this call. Servers that predate call
    /// IDs send none, which still ends the current call.
    pub fn owns(&self, call_id: Option<&str>) -> bool {
        call_id.is_none_or(|id| id.is_empty() || id == self.id)
    }
}

/// `BotChat.vue`'s hold on the selected bot's process: whether this client controls it, and
/// the approvals, questions and choice forms waiting on it. Answers being drafted live in
/// `requests`, keyed `request:question` like the conversation's cards.
#[derive(Default)]
pub struct BotControl {
    /// The process the flags and requests below belong to.
    pub process_id: Option<String>,
    /// The server has confirmed this client controls the process: only the controller
    /// answers, sends, stops or restarts. Unknown, pending or refused all read as false.
    pub controlling: bool,
    /// Owner changes seen since the subscription went out (`controlEvents`), so a slow
    /// subscription reply can't undo a newer one.
    events: u64,
    pub requests: ConversationUiState,
    /// Replies in flight: RPC token to the request they answer.
    replies: HashMap<String, String>,
    reading: bool,
    read_again: bool,
}

impl BotControl {
    fn reset(&mut self, process_id: Option<String>) {
        *self = Self {
            process_id,
            ..Self::default()
        };
    }

    /// The socket dropped: control and replies in flight belonged to it. Nothing is resent;
    /// the drafts stay for the user to answer again once control is confirmed.
    fn revoke(&mut self) {
        self.controlling = false;
        self.events = 0;
        self.replies.clear();
        self.requests.responding.clear();
        self.reading = false;
        self.read_again = false;
    }

    fn holds(&self, process_id: &str) -> bool {
        self.process_id.as_deref() == Some(process_id)
    }

    /// Vue shows one approval at a time, the oldest first.
    pub fn permission(&self) -> Option<&Permission> {
        self.requests.permissions().first()
    }

    pub fn questions(&self) -> &[QuestionRequest] {
        self.requests.questions()
    }

    /// Forms Vue shows in a bot chat: those whose visible fields are all choices, each as a
    /// question card (`formAsQuestions`).
    pub fn choice_forms(&self) -> Vec<(&FormRequest, QuestionRequest)> {
        self.requests
            .forms()
            .iter()
            .filter_map(|form| form_questions(&self.requests, form).map(|q| (form, q)))
            .collect()
    }

    fn find_form(&self, form_id: &str) -> Option<FormRequest> {
        self.requests.forms().iter().find(|f| f.id == form_id).cloned()
    }

    pub fn is_responding(&self, key: &str) -> bool {
        self.requests.is_responding(key)
    }

    fn apply_snapshot(&mut self, mut snapshot: Snapshot) {
        // The chat never shows the transcript; the Work log keeps its own rows.
        snapshot.messages = Vec::new();
        for form in &snapshot.forms {
            seed_form_defaults(&mut self.requests, form);
        }
        self.requests.snapshot = Some(snapshot);
    }

    /// Drop an answered request and the answers drafted for it.
    fn forget(&mut self, key: &str) {
        if let Some(snapshot) = &mut self.requests.snapshot {
            snapshot.permissions.retain(|p| p.id != key);
            snapshot.questions.retain(|q| q.id != key);
            snapshot.forms.retain(|f| f.id != key);
        }
        let prefix = format!("{key}:");
        self.requests.answers.retain(|k, _| !k.starts_with(&prefix));
        self.requests.drafts.retain(|k, _| !k.starts_with(&prefix));
        self.requests.question_other.retain(|k| !k.starts_with(&prefix));
        self.requests.reject_notes.remove(key);
        self.requests.question_step.remove(key);
        self.requests.question_attempted.remove(key);
        self.requests.form_errors.remove(key);
    }
}

/// The option value a chosen label stands for (`formOptionValue`).
fn option_value(field: &FormField, label: &str) -> String {
    field
        .options
        .iter()
        .find(|o| o.label == label)
        .map(|o| o.value.clone())
        .unwrap_or_else(|| label.to_owned())
}

/// A form field's current answer as Vue's `formAnswers` holds it: the chosen option's value
/// or typed text, the chosen values for a multiselect, otherwise its default.
fn form_raw(ui: &ConversationUiState, form: &FormRequest, field: &FormField) -> Value {
    let key = answer_key(&form.id, &field.key);
    let typed = ui.custom_text(&key);
    let chosen = ui.answers.get(&key);
    if field.kind == FormFieldType::Multiselect {
        if chosen.is_none() && typed.is_empty() {
            return field.default_value.clone().unwrap_or(Value::Null);
        }
        return Value::Array(
            chosen
                .into_iter()
                .flatten()
                .map(|label| Value::String(option_value(field, label)))
                .collect(),
        );
    }
    if !typed.is_empty() {
        return Value::String(typed.to_owned());
    }
    match chosen.and_then(|c| c.first()) {
        Some(label) => Value::String(option_value(field, label)),
        None if chosen.is_some() => Value::Null,
        None => field.default_value.clone().unwrap_or(Value::Null),
    }
}

/// `conditionValue`: the referenced field's answer in its own type.
fn condition_value(field: Option<&FormField>, raw: &Value) -> Value {
    match field.map(|f| f.kind) {
        Some(FormFieldType::Number | FormFieldType::Integer) => match raw {
            Value::Number(_) => raw.clone(),
            Value::String(s) if !s.trim().is_empty() => s
                .trim()
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            _ => Value::Null,
        },
        Some(FormFieldType::Boolean) => Value::Bool(raw == &Value::Bool(true)),
        _ => match raw {
            Value::String(_) | Value::Number(_) | Value::Bool(_) => raw.clone(),
            _ => Value::Null,
        },
    }
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// `formFieldVisible`.
fn form_field_visible(ui: &ConversationUiState, form: &FormRequest, field: &FormField) -> bool {
    field.when.iter().all(|condition| {
        let source = form.fields.iter().find(|f| f.key == condition.key);
        let raw = source.map(|s| form_raw(ui, form, s)).unwrap_or(Value::Null);
        let matches = same_value(&condition_value(source, &raw), &condition.value);
        match condition.op {
            FormConditionOp::Eq => matches,
            FormConditionOp::Neq => !matches,
        }
    })
}

/// `formAsQuestions`: a form whose visible fields are all choices, as a question request.
pub fn form_questions(ui: &ConversationUiState, form: &FormRequest) -> Option<QuestionRequest> {
    let fields: Vec<&FormField> = form
        .fields
        .iter()
        .filter(|f| form_field_visible(ui, form, f))
        .collect();
    let choice = |f: &&FormField| {
        matches!(f.kind, FormFieldType::String | FormFieldType::Multiselect) && !f.options.is_empty()
    };
    if fields.is_empty() || !fields.iter().all(choice) {
        return None;
    }
    Some(QuestionRequest {
        id: form.id.clone(),
        questions: fields
            .into_iter()
            .map(|field| {
                let description = field.description.clone().filter(|d| !d.is_empty());
                Question {
                    key: field.key.clone(),
                    question: description
                        .clone()
                        .or_else(|| field.title.clone().filter(|t| !t.is_empty()))
                        .unwrap_or_else(|| field.key.clone()),
                    header: description.and(field.title.clone()),
                    options: field
                        .options
                        .iter()
                        .map(|o| QuestionOption {
                            label: o.label.clone(),
                            description: o.description.clone(),
                        })
                        .collect(),
                    multiple: field.kind == FormFieldType::Multiselect,
                    custom: field.custom,
                    optional: (!(field.required || field.min_items.unwrap_or(0) > 0))
                        .then_some(true),
                }
            })
            .collect(),
    })
}

/// Seed a form's defaults the first time it shows (`applyForms`).
fn seed_form_defaults(ui: &mut ConversationUiState, form: &FormRequest) {
    for field in &form.fields {
        let Some(default) = &field.default_value else { continue };
        let key = answer_key(&form.id, &field.key);
        if ui.answers.contains_key(&key) || ui.drafts.contains_key(&key) {
            continue;
        }
        let label = |value: &str| {
            field
                .options
                .iter()
                .find(|o| o.value == value)
                .map(|o| o.label.clone())
        };
        match default {
            Value::String(value) => match label(value) {
                Some(label) => {
                    ui.answers.insert(key, vec![label]);
                }
                None if !value.is_empty() => {
                    ui.drafts.insert(key, TextEdit::new(value.as_str()));
                }
                None => {}
            },
            Value::Array(values) => {
                let labels: Vec<String> = values
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(label)
                    .collect();
                ui.answers.insert(key, labels);
            }
            _ => {}
        }
    }
}

/// `buildFormAnswer`: the reply's typed answer map, or why it can't be sent yet.
fn build_form_answer(
    ui: &ConversationUiState,
    form: &FormRequest,
) -> Result<serde_json::Map<String, Value>, String> {
    let mut answer = serde_json::Map::new();
    for field in &form.fields {
        if !form_field_visible(ui, form, field) || field.kind == FormFieldType::External {
            continue;
        }
        let label = field.title.clone().unwrap_or_else(|| field.key.clone());
        let raw = form_raw(ui, form, field);
        match field.kind {
            FormFieldType::Boolean => {
                answer.insert(field.key.clone(), Value::Bool(raw == Value::Bool(true)));
            }
            FormFieldType::Number | FormFieldType::Integer => {
                let value = match &raw {
                    Value::Number(n) => n.as_f64(),
                    Value::String(s) if !s.trim().is_empty() => {
                        Some(s.trim().parse::<f64>().unwrap_or(f64::NAN))
                    }
                    _ => None,
                };
                let Some(value) = value else {
                    if field.required {
                        return Err(format!("Answer \"{label}\" before submitting."));
                    }
                    continue;
                };
                if !value.is_finite() {
                    return Err(format!("\"{label}\" must be a number."));
                }
                if field.kind == FormFieldType::Integer && value.fract() != 0.0 {
                    return Err(format!("\"{label}\" must be a whole number."));
                }
                if field.minimum.is_some_and(|min| value < min) {
                    return Err(format!("\"{label}\" must be at least {}.", field.minimum.unwrap_or_default()));
                }
                if field.maximum.is_some_and(|max| value > max) {
                    return Err(format!("\"{label}\" must be at most {}.", field.maximum.unwrap_or_default()));
                }
                let number = if field.kind == FormFieldType::Integer {
                    Value::from(value as i64)
                } else {
                    serde_json::Number::from_f64(value).map(Value::Number).unwrap_or(Value::Null)
                };
                answer.insert(field.key.clone(), number);
            }
            FormFieldType::Multiselect => {
                let mut values: Vec<String> = raw
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
                    .collect();
                let typed = ui.custom_text(&answer_key(&form.id, &field.key));
                if !typed.is_empty() && !values.iter().any(|v| v == typed) {
                    values.push(typed.to_owned());
                }
                if values.is_empty() {
                    if field.required || field.min_items.unwrap_or(0) > 0 {
                        return Err(format!("Answer \"{label}\" before submitting."));
                    }
                    continue;
                }
                if let Some(min) = field.min_items.filter(|min| values.len() < *min as usize) {
                    return Err(format!("Choose at least {min} for \"{label}\"."));
                }
                if let Some(max) = field.max_items.filter(|max| values.len() > *max as usize) {
                    return Err(format!("Choose at most {max} for \"{label}\"."));
                }
                answer.insert(field.key.clone(), Value::from(values));
            }
            FormFieldType::String | FormFieldType::External => {
                let value = raw.as_str().map(str::trim).unwrap_or_default().to_owned();
                if value.is_empty() {
                    if field.required {
                        return Err(format!("Answer \"{label}\" before submitting."));
                    }
                    continue;
                }
                if !field.options.is_empty()
                    && !field.custom
                    && !field.options.iter().any(|o| o.value == value)
                {
                    return Err(format!("Choose a listed value for \"{label}\"."));
                }
                answer.insert(field.key.clone(), Value::String(value));
            }
        }
    }
    Ok(answer)
}

/// Bots & Assistant state held on `AppState`.
pub struct BotsState {
    pin_overrides: HashMap<String, bool>,
    pub bots: Vec<BotItem>,
    pub selected_bot_id: Option<String>,
    /// Each bot's chat timeline keyed by bot ID, so switching back is instant and a send
    /// still on its way stays with its bot.
    pub conversations: HashMap<String, Vec<BotMessage>>,
    /// How far each bot's timeline has been read, keyed by bot ID.
    pub pages: HashMap<String, TimelinePage>,
    /// Each bot's live typing presence (`botPresences`), keyed by the bot ID it names.
    pub presences: HashMap<String, BotPresence>,
    /// Presence events seen per bot, so a snapshot read across a newer event doesn't put back
    /// what that event replaced (`presenceEvents`).
    presence_events: HashMap<String, u64>,
    /// `presence_events` as they stood when the `/api/bots/state` read went out.
    states_seen: Option<HashMap<String, u64>>,
    /// Relay state events seen per bot, so a `/api/bots/state` snapshot that was
    /// read before a newer event cannot put back its older voice, Focus or
    /// process state.
    relay_events: HashMap<String, u64>,
    relay_seen: Option<HashMap<String, u64>>,
    /// Relay states that arrived before `/api/settings/bots` listed their bot.
    /// The two replies race; a state kept here is applied once the list lands.
    pending_states: HashMap<String, BotRelayState>,
    pub loading: bool,
    pub error: Option<String>,
    pub composer: TextEdit,
    drafts: HashMap<String, TextEdit>,
    /// Work log tool groups the user opened.
    pub expanded_rows: HashSet<String>,
    /// The mobile picker is showing instead of a conversation.
    pub picker_open: bool,
    /// Only explicit sends and live inserts get arrival motion, never history pages.
    pub arrival: Option<String>,
    /// Each bot's avatar (`BotAvatar.vue`), keyed by bot ID. `BotItem` keeps only the
    /// monogram, so the face, emoji or mark lives here.
    pub avatars: HashMap<String, BotAvatar>,
    /// Focus mode per bot, from its relay state (`relay.focus`): `(allowed, enabled)`.
    pub focus: HashMap<String, (bool, bool)>,
    /// Whether each bot can take a voice call (`relay.voice.available`).
    pub voice_available: HashMap<String, bool>,
    /// The open voice call, whose pane replaces the chat while it is set.
    pub voice: Option<VoiceCall>,
    /// The header's `⋯` actions menu is open.
    pub menu_open: bool,
    /// A start or restart is in flight (`BotPage.vue` `busy`).
    pub busy: bool,
    /// The Work log drawer is open over the selected bot's chat (`workLogOpen`).
    pub work_log_open: bool,
    /// Each bot's agent transcript, tools and reasoning included, for the Work log.
    pub work_log: HashMap<String, Vec<ChatRow>>,
    pub work_log_loading: bool,
    pub work_log_error: Option<String>,
    pub(crate) subscribed_process: Option<String>,
    /// Control of the subscribed bot process and the requests waiting on it.
    pub control: BotControl,
    /// Numbers each bot subscription, so a reply to an older one can't set control.
    sub_seq: u64,
    loaded: bool,
    pub(crate) settings_in_flight: bool,
    states_in_flight: bool,
}

impl BotsState {
    /// Clean empty bot state for live server connections (zero demo fixtures).
    pub fn live() -> Self {
        Self {
            pin_overrides: HashMap::new(),
            bots: Vec::new(),
            selected_bot_id: None,
            conversations: HashMap::new(),
            pages: HashMap::new(),
            presences: HashMap::new(),
            presence_events: HashMap::new(),
            states_seen: None,
            relay_events: HashMap::new(),
            relay_seen: None,
            pending_states: HashMap::new(),
            loading: false,
            error: None,
            composer: TextEdit::new(""),
            drafts: HashMap::new(),
            expanded_rows: HashSet::new(),
            picker_open: false,
            arrival: None,
            avatars: HashMap::new(),
            focus: HashMap::new(),
            voice_available: HashMap::new(),
            voice: None,
            menu_open: false,
            busy: false,
            work_log_open: false,
            work_log: HashMap::new(),
            work_log_loading: false,
            work_log_error: None,
            subscribed_process: None,
            control: BotControl::default(),
            sub_seq: 0,
            loaded: false,
            settings_in_flight: false,
            states_in_flight: false,
        }
    }

    /// Wipe demo fixtures so live hydration starts completely clean.
    pub fn reset_for_live(&mut self) {
        *self = Self::live();
    }

    pub fn selected(&self) -> Option<&BotItem> {
        self.selected_bot_id
            .as_ref()
            .and_then(|id| self.bots.iter().find(|b| &b.id == id))
            .or_else(|| self.bots.first())
    }

    pub fn messages(&self) -> &[BotMessage] {
        self.selected_id()
            .and_then(|id| self.conversations.get(&id))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// How far the selected bot's timeline has been read.
    pub fn page(&self) -> TimelinePage {
        self.selected_id()
            .and_then(|id| self.pages.get(&id).cloned())
            .unwrap_or_default()
    }

    /// The selected bot's Work log rows.
    pub fn work_log_rows(&self) -> &[ChatRow] {
        self.selected_id()
            .and_then(|id| self.work_log.get(&id))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The bot's agent is mid-turn (any turn, background ones included): the composer's
    /// Stop shows. This never turns the avatar's ring; [`AppState::bot_responding`] does.
    pub fn is_working(&self, bot: &BotItem) -> bool {
        if bot.activity == "working" {
            return true;
        }
        self.work_log
            .get(&bot.id)
            .is_some_and(|rows| rows.iter().any(|m| m.streaming))
    }

    /// `botRows` `responding`: the bot is live (not exited) and its chat shows it typing a
    /// reply to the user. Background turns and helpers' work leave it false.
    pub fn is_responding(&self, bot_id: &str) -> bool {
        let Some(bot) = self.bots.iter().find(|b| b.id == bot_id) else {
            return false;
        };
        let live = bot.activity != "dead" && bot.process_id.is_some();
        live && self.presences.get(bot_id).is_some_and(|p| p.active)
    }

    /// The selected bot's presence while it is responding, for the typing row's label.
    pub fn responding_presence(&self, bot_id: &str) -> Option<&BotPresence> {
        self.is_responding(bot_id)
            .then(|| self.presences.get(bot_id))
            .flatten()
    }

    fn selected_id(&self) -> Option<String> {
        self.selected().map(|bot| bot.id.clone())
    }

    /// The timeline a message or presence naming `bot_id` belongs to: the listed bot with that
    /// ID, else a paired host's bot the owning host names without its host.
    fn timeline_key(&self, bot_id: &str) -> String {
        if self.bots.iter().any(|b| b.id == bot_id) {
            return bot_id.to_owned();
        }
        self.bots
            .iter()
            .find(|b| bot_ids_match(&b.id, bot_id))
            .map(|b| b.id.clone())
            .unwrap_or_else(|| bot_id.to_owned())
    }

    fn push_optimistic(&mut self, bot_id: &str, client_id: &str, text: &str) {
        let created_at = super::routines::format_iso(super::routines::now_secs());
        let rows = self.conversations.entry(bot_id.to_owned()).or_default();
        rows.retain(|m| m.key() != client_id);
        rows.push(BotMessage::local(bot_id, client_id, text, created_at));
    }

    fn find_local_mut(&mut self, client_id: &str) -> Option<&mut BotMessage> {
        self.conversations
            .values_mut()
            .flat_map(|rows| rows.iter_mut())
            .find(|m| m.is_local() && m.client_id() == Some(client_id))
    }

    /// The send's reply came back without the stored copy: stop speaking about delivery.
    fn mark_sent(&mut self, client_id: &str) {
        if let Some(m) = self.find_local_mut(client_id) {
            m.send = SendState::Sent;
            m.slow = false;
            m.error = None;
            m.pending_since = None;
        }
    }

    /// The send failed: the bubble stays, dimmed, with an inline Retry.
    pub(super) fn switch_recipient(&mut self, next: Option<String>) {
        if next == self.selected_bot_id {
            return;
        }
        if let Some(id) = self.selected_bot_id.take() {
            if !self.composer.text.is_empty() {
                self.drafts.insert(id, std::mem::take(&mut self.composer));
            }
        }
        self.composer = next
            .as_ref()
            .and_then(|id| self.drafts.remove(id))
            .unwrap_or_default();
        self.selected_bot_id = next;
    }

    pub(super) fn interrupted(&mut self) {
        for row in self.conversations.values_mut().flatten() {
            if row.send == SendState::Pending {
                row.send = SendState::Failed;
                row.error = Some("Connection lost. Check delivery before retrying.".into());
                row.pending_since = None;
                row.slow = false;
            }
        }
    }

    fn mark_failed(&mut self, client_id: &str, error: String) {
        if let Some(m) = self.find_local_mut(client_id) {
            m.send = SendState::Failed;
            m.slow = false;
            m.error = Some(error);
            m.pending_since = None;
        }
    }

    /// The send's own reply: the stored copy takes the local row's place.
    fn confirm_send(&mut self, client_id: &str, stored: WireMessage) {
        let key = self
            .conversations
            .iter()
            .find(|(_, rows)| {
                rows.iter()
                    .any(|m| m.is_local() && m.client_id() == Some(client_id))
            })
            .map(|(k, _)| k.clone())
            .unwrap_or_else(|| self.timeline_key(&stored.bot_id));
        let rows = self.conversations.entry(key).or_default();
        confirm_local(rows, client_id, stored);
    }

    /// A message from a live `message` / `message_updated` event, in place and once.
    fn apply_live_message(&mut self, message: WireMessage) {
        let key = self.timeline_key(&message.bot_id);
        let rows = self.conversations.entry(key).or_default();
        if upsert_message(rows, message) {
            self.arrival = rows.last().map(|m| m.key().to_owned());
        }
    }

    /// A fresh first page: local sends still on their way stay.
    fn apply_page(
        &mut self,
        bot_id: &str,
        messages: Vec<WireMessage>,
        has_more: bool,
        next_before: Option<String>,
    ) {
        if self.selected_id().as_deref() == Some(bot_id) {
            self.arrival = None;
        }
        let current = self.conversations.remove(bot_id).unwrap_or_default();
        self.conversations
            .insert(bot_id.to_owned(), with_local_rows(messages, &current));
        let page = self.pages.entry(bot_id.to_owned()).or_default();
        page.loaded = true;
        page.loading = false;
        page.has_more = has_more;
        page.next_before = next_before;
    }

    fn apply_older(
        &mut self,
        bot_id: &str,
        messages: Vec<WireMessage>,
        has_more: bool,
        next_before: Option<String>,
    ) {
        prepend_older(
            self.conversations.entry(bot_id.to_owned()).or_default(),
            messages,
        );
        let page = self.pages.entry(bot_id.to_owned()).or_default();
        page.loading_older = false;
        page.has_more = has_more;
        page.next_before = next_before;
    }

    /// `applyPresence`: a live presence event.
    fn apply_presence(&mut self, presence: BotPresence) {
        let key = self.timeline_key(&presence.bot_id);
        *self.presence_events.entry(key.clone()).or_default() += 1;
        self.presences.insert(key, presence);
    }

    /// `applyPresenceSnapshot`: the server's presences put this host's bots right, unless a
    /// newer event for that bot arrived while the read was out.
    fn apply_presence_snapshot(
        &mut self,
        presences: Vec<BotPresence>,
        seen: &HashMap<String, u64>,
    ) {
        for presence in presences {
            let key = self.timeline_key(&presence.bot_id);
            let now = self.presence_events.get(&key).copied().unwrap_or(0);
            if now == seen.get(&key).copied().unwrap_or(0) {
                self.presences.insert(key, presence);
            }
        }
    }

    /// Replace one bot's Work log with a fetched agent snapshot.
    fn apply_conversation(&mut self, bot_id: &str, conv: AgentConversation) {
        let streaming = matches!(conv.snapshot.status, DeliveryStatus::Working);
        let len = conv.snapshot.messages.len();
        let rows: Vec<ChatRow> = conv
            .snapshot
            .messages
            .into_iter()
            .enumerate()
            .map(|(i, m)| chat_row_from_message(m, streaming && i + 1 == len))
            .collect();
        self.work_log.insert(bot_id.to_owned(), rows);
        if let Some(bot) = self.bots.iter_mut().find(|b| b.id == bot_id) {
            if streaming {
                bot.activity = "working".into();
            }
        }
    }

    /// Live agent events for a bot's process: its Work log and its turn status.
    fn apply_bot_events(&mut self, events: &ConversationEvents) {
        let Some(bot_id) = self.bot_id_for_process(&events.process_id) else {
            return;
        };
        let rows = self.work_log.entry(bot_id.clone()).or_default();

        for ev in &events.events {
            match &ev.change {
                Change::Replace { message } => {
                    let row = chat_row_from_message((**message).clone(), false);
                    if let Some(existing) = rows.iter_mut().find(|m| m.id == row.id) {
                        *existing = row;
                    } else {
                        rows.push(row);
                    }
                }
                Change::Append {
                    id,
                    delta,
                    message_kind,
                    ..
                } => {
                    if let Some(existing) = rows.iter_mut().find(|m| &m.id == id) {
                        existing.text.push_str(delta);
                        existing.streaming = true;
                    } else {
                        rows.push(ChatRow {
                            id: id.clone(),
                            role: Role::Assistant,
                            kind: message_kind.unwrap_or(MessageKind::Text),
                            text: delta.clone(),
                            streaming: true,
                            ..ChatRow::default()
                        });
                    }
                }
                Change::Status { status, .. } => {
                    if let Some(bot) = self.bots.iter_mut().find(|b| b.id == bot_id) {
                        bot.activity = if matches!(status, DeliveryStatus::Working) {
                            "working".into()
                        } else {
                            "idle".into()
                        };
                    }
                    if !matches!(status, DeliveryStatus::Working) {
                        for m in rows.iter_mut() {
                            m.streaming = false;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn bot_id_for_process(&self, process_id: &str) -> Option<String> {
        self.bots
            .iter()
            .find(|b| b.process_id.as_deref() == Some(process_id))
            .map(|b| b.id.clone())
    }

    fn apply_overview(&mut self, wire: BotsOverviewWire) {
        let states: HashMap<String, BotState> = wire
            .states
            .into_iter()
            .map(|state| (state.bot_id.clone(), state))
            .collect();

        let previous: HashMap<String, BotItem> = self
            .bots
            .drain(..)
            .map(|item| (item.id.clone(), item))
            .collect();

        let mut items: Vec<BotItem> = Vec::new();
        let avatars = &mut self.avatars;
        let mut add = |bot: Bot, is_remote: bool| {
            avatars.insert(bot.id.clone(), bot.avatar.clone());
            let state = states.get(&bot.id);
            let mut item = item_from_bot(bot, state, is_remote);
            if let Some(&pinned) = self.pin_overrides.get(&item.id) {
                item.pinned = pinned;
            }
            if let Some(old) = previous.get(&item.id) {
                item.activity = old.activity.clone();
                if item.process_id.is_none() {
                    item.process_id = old.process_id.clone();
                }
                if item.session_id.is_none() {
                    item.session_id = old.session_id.clone();
                }
            }
            items.push(item);
        };

        for bot in wire.bots {
            add(bot, false);
        }
        for bot in wire.remote {
            add(bot, true);
        }

        // The assistant first, then this host's bots, then paired hosts'.
        items.sort_by_key(|bot| (!bot.assistant, bot.remote, bot.name.to_ascii_lowercase()));
        self.bots = items;
        // Relay states that beat the bot list still apply now that it exists.
        self.apply_pending_states();

        if self
            .selected_bot_id
            .as_ref()
            .is_none_or(|id| !self.bots.iter().any(|b| &b.id == id))
        {
            self.switch_recipient(self.bots.first().map(|b| b.id.clone()));
        }
    }

    fn merge_sessions(&mut self, sessions: Vec<BotSessionEntry>) {
        for session in sessions {
            let Some(bot_id) = session.bot_id.clone() else {
                continue;
            };
            let live = !session.exited && !session.process_id.is_empty();
            let item = if let Some(item) = self
                .bots
                .iter_mut()
                .find(|b| b.id == bot_id || bot_ids_match(&b.id, &bot_id))
            {
                item
            } else {
                // A session whose bot is not in settings yet (or whose bot
                // was removed): still show it rather than dropping it.
                self.bots.push(stub_bot_from_session(&session));
                self.bots.last_mut().expect("just pushed")
            };
            if live {
                item.process_id = Some(session.process_id.clone());
                item.session_id = Some(session.id.clone());
                item.activity = if session.activity.is_empty() {
                    "idle".into()
                } else {
                    session.activity.clone()
                };
                if item.harness.is_empty() {
                    item.harness = session.harness.clone();
                }
                if item.model.is_none() {
                    item.model = session.model.clone();
                }
            } else if item.process_id.as_deref() == Some(session.process_id.as_str()) {
                item.process_id = None;
                item.session_id = Some(session.id.clone());
                item.activity = "dead".into();
            }
        }
        self.apply_pending_states();

        if self
            .selected_bot_id
            .as_ref()
            .is_none_or(|id| !self.bots.iter().any(|b| &b.id == id))
        {
            self.switch_recipient(self.bots.first().map(|b| b.id.clone()));
        }
    }

    fn apply_live_state(&mut self, state: BotRelayState) -> bool {
        let Some(item) = self
            .bots
            .iter_mut()
            .find(|b| bot_ids_match(&b.id, &state.bot_id))
        else {
            // `/api/bots/state` can answer before `/api/settings/bots`; keep the
            // state until the bot list catches up rather than dropping voice and
            // Focus support for the session.
            self.pending_states.insert(state.bot_id.clone(), state);
            return false;
        };
        self.pending_states.remove(&item.id);
        self.pending_states.remove(&state.bot_id);
        let changed_process = item.process_id != state.process_id;
        self.focus
            .insert(item.id.clone(), (state.focus.allowed, state.focus.enabled));
        self.voice_available
            .insert(item.id.clone(), state.voice.available);
        item.enabled = state.enabled;
        item.process_id = state.process_id.clone();
        if state.process_id.is_none() && item.activity == "working" {
            item.activity = "idle".into();
        }
        changed_process
    }

    /// The listed bot a relay state names, so a paired host's unqualified bot ID
    /// and this host's qualified one share one counter.
    fn relay_key(&self, bot_id: &str) -> String {
        self.bots
            .iter()
            .find(|bot| bot_ids_match(&bot.id, bot_id))
            .map(|bot| bot.id.clone())
            .unwrap_or_else(|| bot_id.to_owned())
    }

    /// Note a relay state that arrived as an event, so an older
    /// `/api/bots/state` snapshot cannot overwrite it.
    fn note_relay_event(&mut self, bot_id: &str) {
        let key = self.relay_key(bot_id);
        *self.relay_events.entry(key).or_default() += 1;
    }

    /// Apply states that raced ahead of the bot list. Each counts as newer than
    /// any snapshot already in flight.
    fn apply_pending_states(&mut self) {
        let pending: Vec<BotRelayState> = self
            .pending_states
            .drain()
            .map(|(_, state)| state)
            .collect();
        for state in pending {
            self.note_relay_event(&state.bot_id);
            self.apply_live_state(state);
        }
    }

    /// Stamp sends the poll hasn't seen, and flag those waiting past 700ms as slow. Returns
    /// whether anything changed and the next time it needs to look again.
    fn poll_sends(&mut self, now: f64) -> (bool, Option<f64>) {
        let mut changed = false;
        let mut next: Option<f64> = None;
        for m in self
            .conversations
            .values_mut()
            .flat_map(|rows| rows.iter_mut())
        {
            if m.send != SendState::Pending || m.slow {
                continue;
            }
            let since = *m.pending_since.get_or_insert(now);
            let due = since + SLOW_SEND_SECS;
            if now >= due {
                m.slow = true;
                changed = true;
            } else {
                next = Some(next.map_or(due, |n: f64| n.min(due)));
            }
        }
        (changed, next)
    }
}

impl AppState {
    /// `botRows` `responding`: the bot is live and typing a reply to the user, which alone
    /// turns its avatar's ring and shows the chat's dots. Background turns don't.
    pub fn bot_responding(&self, bot_id: &str) -> bool {
        self.bots.is_responding(bot_id)
    }

    /// Pin a bot to the mode rail, or unpin it (`setBotPinned`). The rail keeps the choice for
    /// this session; bot settings written by this client don't carry it yet.
    pub fn set_bot_pinned(&mut self, bot_id: &str, pinned: bool) {
        if let Some(bot) = self.bots.bots.iter_mut().find(|b| b.id == bot_id) {
            bot.pinned = pinned;
            self.bots.pin_overrides.insert(bot_id.to_owned(), pinned);
        }
    }

    /// A helper the bot started is waiting on the user (`waitingHelper`).
    pub fn bot_waiting_helper(&self, bot: &BotItem) -> bool {
        let Some(session_id) = bot.session_id.as_deref() else {
            return false;
        };
        self.sessions
            .iter()
            .any(|s| s.parent_id.as_deref() == Some(session_id) && super::shell::session_waiting(s))
    }

    /// The first line of the bot's last chat message, as its row previews it.
    pub fn bot_preview(&self, bot_id: &str) -> Option<String> {
        self.bots
            .conversations
            .get(bot_id)?
            .iter()
            .rev()
            .find(|m| m.message.role == BotMessageRole::Bot)
            .and_then(|m| {
                m.message
                    .text
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
            })
            .map(str::to_owned)
    }

    /// Read the bot list and every bot's relay state and presence once a live connection is up.
    pub fn ensure_bots_loaded(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        if !self.bots.states_in_flight && self.bots.states_seen.is_none() {
            self.bots.states_in_flight = true;
            self.bots.states_seen = Some(self.bots.presence_events.clone());
            self.bots.relay_seen = Some(self.bots.relay_events.clone());
            net.send(NetCommand::HttpGet {
                id: "bot_states".into(),
                path: "/api/bots/state".into(),
            });
        }
        if self.bots.loaded || self.bots.settings_in_flight {
            return;
        }
        self.bots.settings_in_flight = true;
        if self.bots.bots.is_empty() {
            self.bots.loading = true;
        }
        net.send(NetCommand::HttpGet {
            id: "bot_settings".into(),
            path: "/api/settings/bots".into(),
        });
    }

    /// The connection came (back) up: read settings, relay states, presences and the open
    /// timeline again, and subscribe afresh, so anything missed while it was down is put right.
    pub fn bots_on_connected(&mut self) {
        self.bots.loaded = false;
        self.bots.settings_in_flight = false;
        self.bots.states_in_flight = false;
        self.bots.states_seen = None;
        self.bots.relay_seen = None;
        // Counters and raced-ahead states belong to the dropped connection.
        self.bots.relay_events.clear();
        self.bots.pending_states.clear();
        self.bots.subscribed_process = None;
        self.bots.control.revoke();
        for page in self.bots.pages.values_mut() {
            page.loaded = false;
            page.loading = false;
            page.loading_older = false;
        }
        self.ensure_bots_loaded();
        self.bots_ensure_conversation();
    }

    /// Open a bot's conversation, switching tabs and subscribing when live.
    pub fn select_bot(&mut self, bot_id: &str) {
        self.invalidate_attachment_picker();
        self.bots.arrival = None;
        self.drawer_open = false;
        self.project_menu_open = false;
        self.shell.bot_picker_open = false;
        self.shell.select_bot(bot_id);
        self.tab = Tab::Bots;
        let changed = self.bots.selected_bot_id.as_deref() != Some(bot_id);
        self.bots.switch_recipient(Some(bot_id.to_owned()));
        self.bots.picker_open = false;
        if changed {
            self.bots.error = None;
            self.bots.menu_open = false;
            self.bots.work_log_open = false;
            // Leaving a bot's page unmounts its voice call, releasing the
            // microphone rather than keeping it in the background.
            self.end_bot_voice();
        }
        self.ensure_bots_loaded();
        self.bots_ensure_conversation();
        self.enter_mobile_detail();
    }

    /// Bot settings changed elsewhere: read them again so faces and pictures stay current.
    pub(crate) fn bots_on_data_changed(&mut self, payload: &Value) {
        let settings = payload
            .get("topics")
            .and_then(Value::as_array)
            .is_some_and(|topics| topics.iter().any(|t| t.as_str() == Some("settings")));
        if settings && self.conn == ConnState::Live {
            self.bots.loaded = false;
            self.ensure_bots_loaded();
        }
    }

    /// The selected bot's avatar, when its settings carry one.
    pub fn bot_avatar(&self, bot_id: &str) -> Option<&BotAvatar> {
        self.bots.avatars.get(bot_id)
    }

    /// Open or close the bot header's `⋯` actions menu.
    pub fn toggle_bot_menu(&mut self) {
        self.bots.menu_open = !self.bots.menu_open;
    }

    /// `⋯` › `Work log`: open the drawer over the chat and read the bot's agent transcript.
    pub fn open_bot_work_log(&mut self) {
        self.bots.menu_open = false;
        let Some((bot_id, process_id)) = self
            .bots
            .selected()
            .and_then(|b| b.process_id.clone().map(|p| (b.id.clone(), p)))
        else {
            return;
        };
        self.bots.work_log_open = true;
        self.bots.work_log_error = None;
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        if !self.bots.work_log.contains_key(&bot_id) {
            self.bots.work_log_loading = true;
        }
        net.send(NetCommand::HttpGet {
            id: format!("bot_conv:{process_id}"),
            path: format!(
                "/api/agents/{}/conversation",
                url_encode_component(&process_id)
            ),
        });
        self.bots_ensure_conversation();
    }

    /// Close the Work log drawer. Returns whether it was open, for an Escape handler.
    pub fn close_bot_work_log(&mut self) -> bool {
        std::mem::replace(&mut self.bots.work_log_open, false)
    }

    /// Open or fold a Work log tool group.
    pub fn toggle_bot_work_log_row(&mut self, id: &str) {
        if !self.bots.expanded_rows.remove(id) {
            self.bots.expanded_rows.insert(id.to_owned());
        }
    }

    /// `BotPage.vue` `restart(fresh)`: restart a running bot over the socket, or start one
    /// that isn't running, on a new conversation when `fresh`.
    pub fn restart_bot(&mut self, fresh: bool) {
        self.bots.menu_open = false;
        if self.bots.busy {
            return;
        }
        let Some(bot) = self.bots.selected().cloned() else {
            return;
        };
        self.bots.error = None;
        if self.conn != ConnState::Live {
            // Offline demo: the bot simply comes back, its Work log fresh when asked.
            if fresh {
                self.bots.work_log.insert(bot.id.clone(), Vec::new());
            }
            if let Some(item) = self.bots.bots.iter_mut().find(|b| b.id == bot.id) {
                item.activity = "idle".into();
                item.enabled = true;
                if item.process_id.is_none() {
                    item.process_id = Some(format!("bot_proc_{}", item.id));
                }
            }
            return;
        }
        // `bot_restart` is a control operation: another client's bot isn't restarted from
        // here, and control is never claimed on the user's behalf.
        if bot.process_id.is_some() && !self.bot_controlling() {
            self.bots.error = Some(format!("Take control of {} to restart it.", bot.name));
            return;
        }
        let Some(net) = self.net.clone() else { return };
        self.bots.busy = true;
        match bot.process_id.clone() {
            Some(process_id) => net.send(NetCommand::Rpc {
                id: format!("bot_restart:{}", bot.id),
                tool: "patterm:bot:restart".into(),
                arguments: serde_json::json!({ "process_id": process_id, "fresh": fresh }),
            }),
            None => net.send(NetCommand::HttpPost {
                id: format!("bot_start:{}", bot.id),
                path: format!("/api/bots/{}/start", url_encode_component(&bot.id)),
                body: Some(serde_json::json!({ "fresh": fresh })),
            }),
        }
        // The chat timeline is the bot's own and outlives conversations; only the agent
        // transcript starts over.
        if fresh {
            self.bots.work_log.insert(bot.id.clone(), Vec::new());
        }
    }

    /// Turn the selected bot's Focus mode on or off (`setBotFocus`).
    pub fn toggle_bot_focus(&mut self) {
        self.bots.menu_open = false;
        let Some(bot_id) = self.bots.selected_id() else {
            return;
        };
        let (allowed, enabled) = self.bots.focus.get(&bot_id).copied().unwrap_or_default();
        if !allowed {
            return;
        }
        self.bots.focus.insert(bot_id.clone(), (allowed, !enabled));
        if self.conn != ConnState::Live {
            return;
        }
        if let Some(net) = self.net.clone() {
            net.send(NetCommand::HttpPut {
                id: format!("bot_focus:{bot_id}"),
                path: format!("/api/bots/{}/focus", url_encode_component(&bot_id)),
                body: Some(serde_json::json!({ "enabled": !enabled })),
            });
        }
    }

    /// Stop the bot's current turn (`BotChat.vue` `interrupt`).
    pub fn interrupt_bot(&mut self) {
        let Some(bot) = self.bots.selected().cloned() else {
            return;
        };
        if !self.bot_controlling() {
            return;
        }
        if self.conn == ConnState::Live {
            if let (Some(net), Some(process_id)) = (self.net.clone(), bot.process_id.clone()) {
                net.send(NetCommand::Rpc {
                    id: format!("bot_interrupt:{process_id}"),
                    tool: "patterm:agent:interrupt".into(),
                    arguments: serde_json::json!({ "process_id": process_id }),
                });
                return;
            }
        }
        if let Some(item) = self.bots.bots.iter_mut().find(|b| b.id == bot.id) {
            item.activity = "idle".into();
        }
        if let Some(p) = self.bots.presences.get_mut(&bot.id) {
            p.active = false;
        }
        if let Some(rows) = self.bots.work_log.get_mut(&bot.id) {
            for m in rows.iter_mut() {
                m.streaming = false;
            }
        }
    }

    /// Whether the bot's relay says it can take a voice call
    /// (`relay.voice.available`): voice is on and it runs a Codex profile.
    pub fn bot_voice_available(&self, bot_id: &str) -> bool {
        self.bots
            .voice_available
            .get(bot_id)
            .copied()
            .unwrap_or(false)
    }

    /// The open voice call, if one is showing.
    pub fn bot_voice(&self) -> Option<&VoiceCall> {
        self.bots.voice.as_ref()
    }

    /// Whether the header can start a call with this bot. A call needs a live
    /// Codex session and a browser peer; a paired host's bot is set up and
    /// carried there, which this client cannot do yet.
    pub fn can_start_bot_voice(&self, bot: &BotItem) -> bool {
        self.conn == ConnState::Live
            && !bot.remote
            && bot.host.is_none()
            && bot.enabled
            && bot.process_id.is_some()
            && self.bot_voice_available(&bot.id)
    }

    /// The header's voice button: open the call pane and start a call, or close
    /// the open one (`mode = mode === 'voice' ? 'chat' : 'voice'`).
    pub fn toggle_bot_voice(&mut self) {
        if self.bots.voice.is_some() {
            self.end_bot_voice();
        } else {
            self.start_bot_voice();
        }
    }

    fn start_bot_voice(&mut self) {
        let Some(bot) = self.bots.selected() else {
            return;
        };
        if self.bots.voice.is_some() || !self.can_start_bot_voice(bot) {
            return;
        }
        let bot_id = bot.id.clone();
        let Some(process_id) = bot.process_id.clone() else { return };
        // The root poll closes a call whose bot is no longer the selected one;
        // pin the selection before the call exists.
        self.bots.selected_bot_id = Some(bot_id.clone());
        let call = VoiceCall::new(uuid::new_v4(), bot_id, process_id);
        let call_id = call.id.clone();
        self.bots.voice = Some(call);
        if let Err(detail) = voice::start(call_id.clone()) {
            self.voice_fail(&call_id, detail);
        }
    }

    /// End voice: release the microphone and peer, then hang up on the server.
    /// The pane closes, as `@end` returns the bot page to chat.
    pub fn end_bot_voice(&mut self) {
        let Some(call) = self.bots.voice.take() else {
            return;
        };
        voice::end();
        self.send_voice_stop(&call.id);
    }

    /// Try again with a fresh session; a Patterm call is single use.
    pub fn retry_bot_voice(&mut self) {
        if let Some(call) = self.bots.voice.take() {
            voice::end();
            self.send_voice_stop(&call.id);
        }
        self.start_bot_voice();
    }

    /// Mute or unmute the microphone. Only a connected call can mute, matching
    /// the disabled Mute button before the peer connects.
    pub fn toggle_bot_voice_mute(&mut self) {
        let Some(call) = self.bots.voice.as_mut() else {
            return;
        };
        if call.status != VoiceStatus::Connected {
            return;
        }
        call.muted = !call.muted;
        voice::set_muted(call.muted);
    }

    /// Hang up a call that failed locally and keep it for Retry.
    fn voice_fail(&mut self, call_id: &str, detail: impl Into<String>) {
        let detail = detail.into();
        let Some(call) = self.bots.voice.as_mut().filter(|c| c.id == call_id) else {
            return;
        };
        if call.status == VoiceStatus::Failed {
            return;
        }
        call.status = VoiceStatus::Failed;
        call.failure = detail;
        call.muted = false;
        // The browser owns the microphone; drop it at once rather than leaving
        // it open behind a failed call.
        voice::end();
        self.send_voice_stop(call_id);
    }

    fn send_voice_stop(&self, call_id: &str) {
        let Some(net) = self.net.clone() else {
            return;
        };
        net.send(NetCommand::HttpPost {
            id: format!("voice_stop:{call_id}"),
            path: "/api/bots/voice/stop".into(),
            body: Some(serde_json::json!({ "call_id": call_id })),
        });
    }

    /// Relay the browser's offer, which names the call, to the bot's relay.
    fn voice_send_start(&mut self, call_id: &str, sdp: String) {
        let Some(call) = self.bots.voice.as_ref().filter(|c| c.id == call_id) else {
            return;
        };
        if call.status.ended() { return; }
        let Some(net) = self.net.clone() else {
            self.voice_fail(call_id, "Patterm is not connected.");
            return;
        };
        let arguments = serde_json::json!({
            "bot_id": call.bot_id,
            "call_id": call_id,
            "sdp": sdp,
            "process_id": call.process_id,
        });
        net.send(NetCommand::Rpc {
            id: format!("voice_start:{call_id}"),
            tool: "patterm:voice:start".into(),
            arguments,
        });
    }

    fn voice_on_start_reply(
        &mut self,
        call_id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(call) = self.bots.voice.as_ref().filter(|c| c.id == call_id) else {
            return;
        };
        // A call cancelled while it connected must not be reopened by a late
        // reply.
        if call.status.ended() {
            return;
        }
        if !ok {
            self.voice_fail(
                call_id,
                error.unwrap_or_else(|| "The voice call could not start.".into()),
            );
            return;
        }
        let sdp = result
            .as_ref()
            .and_then(|value| value.get("sdp"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        match sdp {
            Some(sdp) => voice::accept(call_id, sdp),
            None => {
                let name = self
                    .bots
                    .bots
                    .iter()
                    .find(|bot| bot.id == call.bot_id)
                    .map(|bot| bot.name.clone())
                    .unwrap_or_else(|| "The bot".into());
                self.voice_fail(call_id, format!("{name} did not answer the voice call"));
            }
        }
    }

    /// Apply one browser-peer signal. A signal for another call, or a newer one,
    /// is ignored.
    fn apply_voice_signal(&mut self, signal: voice::Signal) -> bool {
        if self
            .bots
            .voice
            .as_ref()
            .is_none_or(|call| call.id != signal.call_id)
        {
            return false;
        }
        match signal.kind {
            SignalKind::Offer(sdp) => self.voice_send_start(&signal.call_id.clone(), sdp),
            SignalKind::Connected => {
                if let Some(call) = self
                    .bots
                    .voice
                    .as_mut()
                    .filter(|call| call.id == signal.call_id && !call.status.ended())
                {
                    call.status = VoiceStatus::Connected;
                    call.failure.clear();
                }
            }
            SignalKind::Connecting => {
                if let Some(call) = self.bots.voice.as_mut().filter(|call| {
                    call.id == signal.call_id && call.status == VoiceStatus::Connected
                }) {
                    call.status = VoiceStatus::Connecting;
                }
            }
            SignalKind::Failed(detail) => self.voice_fail(&signal.call_id, detail),
        }
        true
    }

    /// `thread/realtime/*`: the last spoken line, a failure, and the server
    /// ending this call.
    fn bots_on_realtime(&mut self, payload: &Value) {
        let Some(bot_id) = payload.get("bot_id").and_then(Value::as_str) else {
            return;
        };
        let Some(method) = payload.get("method").and_then(Value::as_str) else {
            return;
        };
        let params = payload.get("params").cloned().unwrap_or(Value::Null);
        let mut hang_up: Option<String> = None;
        {
            let Some(call) = self
                .bots
                .voice
                .as_mut()
                .filter(|call| call.bot_id == bot_id)
            else {
                return;
            };
            if !call.owns(params.get("call_id").and_then(Value::as_str)) {
                return;
            }
            match method {
                "thread/realtime/transcript/done" => {
                    if let Some(text) = params.get("text").and_then(Value::as_str)
                        && !text.trim().is_empty()
                    {
                        call.caption = text.trim().to_owned();
                    }
                }
                "thread/realtime/error" => {
                    if let Some(message) = params.get("message").and_then(Value::as_str)
                        && !message.trim().is_empty()
                    {
                        call.failure = message.trim().to_owned();
                    }
                }
                "thread/realtime/closed" => {
                    // A close for a failed call leaves the failure showing so
                    // Retry still explains what happened.
                    if call.status != VoiceStatus::Failed {
                        call.status = VoiceStatus::Ended;
                    }
                    call.muted = false;
                    hang_up = Some(call.id.clone());
                }
                _ => {}
            }
        }
        if let Some(call_id) = hang_up {
            voice::end();
            self.send_voice_stop(&call_id);
        }
    }

    /// A call survives only while its bot is live with voice. Losing voice, a
    /// restart or a stopped session closes the pane and releases the microphone.
    fn voice_reconcile(&mut self) -> bool {
        let Some(call) = self.bots.voice.as_ref() else { return false };
        if self.bots.bots.iter().any(|bot| {
            bot.id == call.bot_id && bot.enabled && !bot.remote && bot.host.is_none()
                && bot.process_id.as_ref() == Some(&call.process_id)
                && self.bot_voice_available(&bot.id)
        }) {
            return false;
        }
        // Closing the pane hangs up locally; the server reconciles its own call.
        if let Some(call) = self.bots.voice.take() {
            voice::end();
            self.send_voice_stop(&call.id);
        }
        true
    }

    /// Open the session context beside the bot (`openPeek({ kind: 'context' })`).
    pub fn open_bot_context(&mut self) {
        self.bots.menu_open = false;
        self.context.sidebar_open = true;
        self.ensure_context_loaded();
        self.ensure_session_context_loaded();
    }

    /// Open Settings › Bots on the selected bot (`openSettings`).
    pub fn open_bot_settings(&mut self) {
        self.bots.menu_open = false;
        let id = self.bots.selected_id();
        self.open_settings(super::settings::SettingsSection::Bots);
        if let Some(id) = id {
            self.settings_edit_bot(&id);
        }
    }

    /// Pin or unpin the selected bot on the mode rail from its menu.
    pub fn toggle_selected_bot_pinned(&mut self) {
        self.bots.menu_open = false;
        if let Some(bot) = self.bots.selected().cloned() {
            self.set_bot_pinned(&bot.id, !bot.pinned);
        }
    }

    /// Open the helper the bot started that is waiting on the user (`openHelper`).
    pub fn open_bot_waiting_helper(&mut self) {
        let Some(session_id) = self.bots.selected().and_then(|b| b.session_id.clone()) else {
            return;
        };
        let helper = self
            .sessions
            .iter()
            .find(|s| {
                s.parent_id.as_deref() == Some(session_id.as_str())
                    && super::shell::session_waiting(s)
            })
            .map(|s| s.id.clone());
        if let Some(id) = helper {
            self.select_session(&id);
        }
    }

    /// Open the mobile bot picker sheet without leaving the Bots tab.
    pub fn show_bot_picker(&mut self) {
        self.shell.bot_picker_open = true;
    }

    /// Read the selected bot's chat timeline when it hasn't been, and keep its agent process
    /// subscribed for its turn status and the Work log.
    pub(crate) fn bots_ensure_conversation(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let Some(bot) = self.bots.selected().cloned() else {
            return;
        };

        let page = self.bots.pages.entry(bot.id.clone()).or_default();
        if !page.loaded && !page.loading {
            page.loading = true;
            if !self.bots.conversations.contains_key(&bot.id) {
                self.bots.loading = true;
            }
            self.bots.error = None;
            net.send(NetCommand::HttpGet {
                id: format!("bot_msgs:{}", bot.id),
                path: format!(
                    "/api/bots/{}/messages?limit={PAGE_LIMIT}",
                    url_encode_component(&bot.id)
                ),
            });
        }

        let Some(process_id) = bot.process_id.clone() else {
            return;
        };
        if self.bots.subscribed_process.as_deref() == Some(process_id.as_str()) {
            return;
        }
        if let Some(previous) = self.bots.subscribed_process.take() {
            net.send(NetCommand::Rpc {
                id: format!("bot_unsub:{previous}"),
                tool: "patterm:agent:subscribe".into(),
                arguments: serde_json::json!({
                    "process_id": previous,
                    "subscribed": false,
                }),
            });
        }
        self.bots.subscribed_process = Some(process_id.clone());
        // Control and pending requests belong to the process; nothing carries over.
        self.bots.control.reset(Some(process_id.clone()));
        self.bots.sub_seq += 1;
        net.send(NetCommand::Rpc {
            id: format!("bot_sub:{}:{process_id}", self.bots.sub_seq),
            tool: "patterm:agent:subscribe".into(),
            arguments: serde_json::json!({
                "process_id": process_id,
                "subscribed": true,
                "snapshot": false,
            }),
        });
        if self.bots.work_log_open {
            net.send(NetCommand::HttpGet {
                id: format!("bot_conv:{process_id}"),
                path: format!(
                    "/api/agents/{}/conversation",
                    url_encode_component(&process_id)
                ),
            });
        }
    }

    /// `Load older messages`: the page before the first row, in front of it.
    pub fn load_older_bot_messages(&mut self) {
        let Some(bot_id) = self.bots.selected_id() else {
            return;
        };
        let page = self.bots.pages.entry(bot_id.clone()).or_default();
        if page.loading_older || !page.can_load_older() || self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let cursor = page.next_before.clone().unwrap_or_default();
        page.loading_older = true;
        net.send(NetCommand::HttpGet {
            id: format!("bot_older:{bot_id}"),
            path: format!(
                "/api/bots/{}/messages?before={}&limit={PAGE_LIMIT}",
                url_encode_component(&bot_id),
                url_encode_component(&cursor)
            ),
        });
    }

    /// Send the composer to the selected bot, optimistically: the bubble shows and the
    /// composer clears at once, and the stored copy replaces the bubble when it arrives.
    pub fn send_bot_message(&mut self) {
        if !matches!(self.conn, ConnState::Live | ConnState::Demo) {
            return;
        }
        let raw = self.bots.composer.text.clone();
        let files = self.ready_files();
        if self.attachments_block_send().is_some() || (raw.trim().is_empty() && files.is_empty()) {
            return;
        }
        let Some(bot_id) = self.bots.selected_id() else {
            return;
        };
        if self.bot_observing() {
            return;
        }
        let process_id = self.bots.selected().and_then(|bot| bot.process_id.clone());
        if self.conn == ConnState::Live && process_id.is_none() {
            self.bots.error = Some("This bot is not running".into());
            return;
        }
        self.bots.composer = TextEdit::new("");
        self.bots.error = None;

        let client_id = uuid::new_v4();
        self.bots.push_optimistic(&bot_id, &client_id, &raw);
        self.bots.arrival = Some(client_id.clone());
        if !files.is_empty() {
            self.supplemental_files
                .remove(&super::conversation::UploadOwner::Bot(bot_id.clone()));
            if let Some(row) = self.bots.find_local_mut(&client_id) {
                row.message
                    .metadata
                    .insert("attachments".into(), serde_json::json!(files));
            }
        }
        self.deliver_bot_message(&bot_id, &client_id, raw, process_id);
    }

    /// Retry a failed send under the same client ID, so the server stores it once.
    pub fn retry_bot_message(&mut self, client_id: &str) {
        if self.bot_observing() {
            return;
        }
        let Some((bot_id, text)) = self
            .bots
            .find_local_mut(client_id)
            .filter(|m| m.send == SendState::Failed)
            .map(|m| {
                m.send = SendState::Pending;
                m.slow = false;
                m.error = None;
                m.pending_since = None;
                (m.message.bot_id.clone(), m.message.text.clone())
            })
        else {
            return;
        };
        let bot_id = self.bots.timeline_key(&bot_id);
        let process_id = self
            .bots
            .bots
            .iter()
            .find(|b| b.id == bot_id)
            .and_then(|b| b.process_id.clone());
        self.bots.error = None;
        self.deliver_bot_message(&bot_id, client_id, text, process_id);
    }

    fn deliver_bot_message(
        &mut self,
        bot_id: &str,
        client_id: &str,
        text: String,
        process_id: Option<String>,
    ) {
        if self.conn == ConnState::Live {
            match (&self.net, process_id) {
                (Some(net), Some(process_id)) => {
                    let attachments = self
                        .bots
                        .find_local_mut(client_id)
                        .and_then(|row| row.message.metadata.get("attachments").cloned())
                        .unwrap_or_else(|| Value::Array(Vec::new()));
                    net.send(NetCommand::Rpc {
                        id: format!("bot_send:{client_id}"),
                        tool: "patterm:bot:send".into(),
                        arguments: serde_json::json!({
                            "bot_id": bot_id,
                            "process_id": process_id,
                            "text": text,
                            "client_message_id": client_id,
                            "attachments": attachments,
                        }),
                    });
                }
                _ => self
                    .bots
                    .mark_failed(client_id, "This bot is not running".into()),
            }
            return;
        }

        // Offline demo: the server's copy comes straight back, then a reply.
        let mut stored = BotMessage::local(bot_id, client_id, &text, String::new()).message;
        stored.id = format!("demo-{client_id}");
        stored.created_at = super::routines::format_iso(super::routines::now_secs());
        self.bots.confirm_send(client_id, stored);
        self.demo_bot_reply(bot_id, &text);
    }

    /// Flag sends still waiting past 700ms as slow (`Sending…`) and ask to be woken for the
    /// next one due. Wire from `AppState::poll`: `changed |= self.bots_poll(now, tx);`.
    pub fn bots_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let mut changed = self.voice_reconcile();
        // The browser peer reports connection changes asynchronously; drain them
        // here rather than wiring a second waker.
        for signal in voice::drain() {
            changed |= self.apply_voice_signal(signal);
        }
        let (send_changed, next) = self.bots.poll_sends(now);
        if let Some(due) = next {
            tx.wake_at(due);
        }
        if self.bots.voice.as_ref().is_some_and(|c| !c.status.ended()) {
            tx.wake_after(std::time::Duration::from_millis(250));
        }
        changed || send_changed
    }

    pub(crate) fn bots_on_net_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if let Some(call_id) = id.strip_prefix("voice_start:") {
            self.voice_on_start_reply(call_id, ok, result, error);
            return;
        }

        if id == "bot_settings" {
            self.bots.settings_in_flight = false;
            self.bots.loading = false;
            if ok {
                if let Some(wire) = result.as_ref().and_then(parse_overview) {
                    self.bots.apply_overview(wire);
                    self.bots.loaded = true;
                    self.bots_ensure_conversation();
                    return;
                }
                self.bots.error = Some("Bots could not be read".into());
            } else {
                self.bots.error = Some(error.unwrap_or_else(|| "Bots unavailable".into()));
            }
            return;
        }

        if id == "bot_states" {
            self.bots.states_in_flight = false;
            let seen = self.bots.states_seen.clone().unwrap_or_default();
            let relay_seen = self.bots.relay_seen.clone().unwrap_or_default();
            match result.filter(|_| ok) {
                Some(value) => {
                    let (states, presences) = parse_states(&value);
                    for state in states {
                        // A pushed state that landed while the read was out is
                        // newer than this snapshot; keep it.
                        let key = self.bots.relay_key(&state.bot_id);
                        let now = self.bots.relay_events.get(&key).copied().unwrap_or(0);
                        if now != relay_seen.get(&key).copied().unwrap_or(0) {
                            continue;
                        }
                        self.bots.apply_live_state(state);
                    }
                    self.bots.apply_presence_snapshot(presences, &seen);
                }
                // Without the snapshot the bots keep their last events; read again next time.
                None => {
                    self.bots.states_seen = None;
                    self.bots.relay_seen = None;
                }
            }
            return;
        }

        if let Some(bot_id) = id.strip_prefix("bot_msgs:") {
            self.bots.loading = false;
            let parsed = result.as_ref().filter(|_| ok).and_then(parse_page);
            match parsed {
                Some((messages, has_more, next_before)) => {
                    self.bots
                        .apply_page(bot_id, messages, has_more, next_before);
                }
                None => {
                    if let Some(page) = self.bots.pages.get_mut(bot_id) {
                        page.loading = false;
                    }
                    self.bots.error = Some(error.unwrap_or_else(|| "Chat unavailable".into()));
                }
            }
            return;
        }

        if let Some(bot_id) = id.strip_prefix("bot_older:") {
            let parsed = result.as_ref().filter(|_| ok).and_then(parse_page);
            match parsed {
                Some((messages, has_more, next_before)) => {
                    self.bots
                        .apply_older(bot_id, messages, has_more, next_before);
                }
                None => {
                    if let Some(page) = self.bots.pages.get_mut(bot_id) {
                        page.loading_older = false;
                    }
                    self.bots.error =
                        Some(error.unwrap_or_else(|| "Older messages unavailable".into()));
                }
            }
            return;
        }

        if let Some(process_id) = id.strip_prefix("bot_conv:") {
            self.bots.work_log_loading = false;
            let conv = result
                .filter(|_| ok)
                .and_then(|v| serde_json::from_value::<AgentConversation>(v).ok())
                .filter(|conv| conv.process_id == process_id);
            match conv {
                Some(conv) => {
                    if let Some(bot_id) = self.bots.bot_id_for_process(&conv.process_id) {
                        self.bots.apply_conversation(&bot_id, conv);
                    }
                }
                None => {
                    self.bots.work_log_error =
                        Some(error.unwrap_or_else(|| "Work log unavailable".into()));
                }
            }
            return;
        }

        if let Some(client_id) = id.strip_prefix("bot_send:") {
            if !ok {
                self.bots
                    .mark_failed(client_id, error.unwrap_or_else(|| "Send failed".into()));
                return;
            }
            let stored = result
                .as_ref()
                .and_then(|v| v.get("message"))
                .and_then(parse_wire_message);
            match stored {
                Some(message) => self.bots.confirm_send(client_id, message),
                None => self.bots.mark_sent(client_id),
            }
            return;
        }
        if let Some(bot_id) = id
            .strip_prefix("bot_restart:")
            .or_else(|| id.strip_prefix("bot_start:"))
        {
            self.bots.busy = false;
            if !ok {
                self.bots.error = Some(error.unwrap_or_else(|| "The bot could not start".into()));
                return;
            }
            let started = result
                .and_then(|value| parse_state(&value))
                .filter(|state| state.process_id.is_some());
            if let Some(state) = started {
                if let Some(item) = self.bots.bots.iter_mut().find(|b| b.id == bot_id) {
                    item.process_id = state.process_id;
                    item.session_id = state.session_id.or(item.session_id.take());
                    item.activity = "idle".into();
                }
                self.bots.subscribed_process = None;
                self.bots_ensure_conversation();
            }
            return;
        }
        if let Some(bot_id) = id.strip_prefix("bot_focus:") {
            if ok {
                if let Some(state) =
                    result.and_then(|value| serde_json::from_value::<BotRelayState>(value).ok())
                {
                    self.bots.note_relay_event(&state.bot_id);
                    self.bots.apply_live_state(state);
                }
            } else {
                if let Some(entry) = self.bots.focus.get_mut(bot_id) {
                    entry.1 = !entry.1;
                }
                self.bots.error = Some(error.unwrap_or_else(|| "Focus mode unavailable".into()));
            }
            return;
        }
        if let Some((seq, process_id)) = id
            .strip_prefix("bot_sub:")
            .and_then(|rest| rest.split_once(':'))
        {
            if seq.parse().ok() == Some(self.bots.sub_seq) {
                self.bot_subscribed(process_id, ok, result.as_ref());
            }
            return;
        }
        if let Some(process_id) = id.strip_prefix("bot_snap:") {
            self.bot_snapshot_reply(process_id, ok, result);
            return;
        }
        if let Some(token) = id.strip_prefix("bot_reply:") {
            self.bot_interaction_reply(token, ok, error);
            return;
        }
        if let Some(process_id) = id.strip_prefix("bot_claim:") {
            // The server publishes the new owner before it acknowledges the claim, so only a
            // refusal needs saying here.
            if !ok && self.bots.control.holds(process_id) {
                self.bots.error = Some(error.unwrap_or_else(|| "Could not take control".into()));
            }
            return;
        }
        // bot_unsub / bot_interrupt replies need no work.
    }

    /// Apply a pushed `assistant-event` (`BotEvent`). Returns true when it was one.
    pub(crate) fn bots_on_server_push(&mut self, kind: &str, payload: Value) -> bool {
        if kind != "assistant-event" {
            return false;
        }
        let Some(event_type) = payload.get("type").and_then(Value::as_str) else {
            return true;
        };
        match event_type {
            "state" => {
                let state = payload
                    .get("state")
                    .and_then(|v| serde_json::from_value::<BotRelayState>(v.clone()).ok());
                if let Some(state) = state {
                    self.bots.note_relay_event(&state.bot_id);
                    let changed_process = self.bots.apply_live_state(state);
                    if changed_process
                        && self
                            .bots
                            .selected()
                            .is_some_and(|bot| bot.process_id.is_some())
                    {
                        self.bots_ensure_conversation();
                    }
                }
            }
            "message" | "message_updated" => {
                if let Some(message) = payload.get("message").and_then(parse_wire_message) {
                    self.bots.apply_live_message(message);
                }
            }
            "presence" => {
                let presence = payload
                    .get("presence")
                    .and_then(|v| serde_json::from_value::<BotPresence>(v.clone()).ok());
                if let Some(presence) = presence {
                    self.bots.apply_presence(presence);
                }
            }
            "realtime" => self.bots_on_realtime(&payload),
            _ => {}
        }
        true
    }

    pub(crate) fn bots_on_conversation_events(&mut self, events: &ConversationEvents) {
        self.bots.apply_bot_events(events);
        if !self.bots.control.holds(&events.process_id) {
            return;
        }
        // `BotChat.vue` `applyStreamEvent`: pending requests changed, a turn settled, or
        // events were missed; read the snapshot again.
        let stale = events.resync
            || events.events.iter().any(|ev| match &ev.change {
                Change::Pending => true,
                Change::Status { status, .. } => !matches!(
                    status,
                    DeliveryStatus::Working | DeliveryStatus::Permission | DeliveryStatus::Question
                ),
                _ => false,
            });
        if stale {
            self.read_bot_requests();
        }
    }

    pub(crate) fn bots_sync_sessions(&mut self, sessions: Vec<BotSessionEntry>) {
        self.bots.merge_sessions(sessions);
    }

    fn demo_bot_reply(&mut self, bot_id: &str, sent: &str) {
        let rows = self
            .bots
            .conversations
            .entry(bot_id.to_owned())
            .or_default();
        let reply = demo_message(
            &format!("demo-reply-{}", rows.len() + 1),
            bot_id,
            BotMessageRole::Bot,
            BotMessageChannel::Patterm,
            &format!(
                "Got it — I'll pick that up now.\n\n> {}\n\nI'll report back when it lands.",
                sent.lines().next().unwrap_or_default().trim()
            ),
            0,
        );
        rows.push(BotMessage::stored(reply));
    }
}

// ---------------------------------------------------------------------------
// Control, approvals, questions and choice forms (`BotChat.vue`)
// ---------------------------------------------------------------------------

impl AppState {
    /// The selected bot's process, when its chat is live.
    fn selected_bot_process(&self) -> Option<&str> {
        self.bots.selected().and_then(|bot| bot.process_id.as_deref())
    }

    /// This client may answer, send to, stop or restart the selected bot (Vue `controlling`).
    /// Offline, the demo always may.
    pub fn bot_controlling(&self) -> bool {
        match self.conn {
            ConnState::Demo => true,
            ConnState::Live => self.selected_bot_process().is_some_and(|process| {
                self.bots.control.holds(process) && self.bots.control.controlling
            }),
            _ => false,
        }
    }

    /// The selected bot runs but this client's control isn't confirmed: another client owns
    /// it, the subscription is pending or failed, or the socket came back. The chat offers
    /// Take control and every write waits (Vue's browser `!controlling`).
    pub fn bot_observing(&self) -> bool {
        self.conn == ConnState::Live
            && self.selected_bot_process().is_some()
            && !self.bot_controlling()
    }

    /// The selected bot's control and pending requests, once they belong to its process.
    pub fn bot_requests(&self) -> Option<&BotControl> {
        match self.conn {
            ConnState::Demo => Some(&self.bots.control),
            ConnState::Live => self
                .selected_bot_process()
                .filter(|process| self.bots.control.holds(process))
                .map(|_| &self.bots.control),
            _ => None,
        }
    }

    /// An owner change for a process (`terminal-control`). Only the bot's own matters here.
    pub(crate) fn bots_on_control_change(&mut self, process_id: &str, controlling: bool) {
        let control = &mut self.bots.control;
        if !control.holds(process_id) {
            return;
        }
        control.events += 1;
        control.controlling = controlling;
    }

    /// `Take control`: ask the server to make this client the bot's owner. The owner change
    /// arrives as a `terminal-control` push; nothing is claimed or resent automatically.
    pub fn take_bot_control(&mut self) {
        if self.conn == ConnState::Demo {
            self.bots.control.controlling = true;
            return;
        }
        if self.conn != ConnState::Live {
            return;
        }
        let (Some(net), Some(process_id)) = (
            self.net.clone(),
            self.selected_bot_process().map(str::to_owned),
        ) else {
            return;
        };
        if !self.bots.control.holds(&process_id) {
            return;
        }
        self.bots.error = None;
        net.send(NetCommand::Rpc {
            id: format!("bot_claim:{process_id}"),
            tool: "patterm:terminal:take-control".into(),
            arguments: serde_json::json!({ "process_id": process_id }),
        });
    }

    /// The subscription reply says who controls the process; then read its pending requests.
    fn bot_subscribed(&mut self, process_id: &str, ok: bool, result: Option<&Value>) {
        if self.conn != ConnState::Live || !self.bots.control.holds(process_id) {
            return;
        }
        let controlling = result
            .filter(|_| ok)
            .and_then(|value| value.get("controlling"))
            .and_then(Value::as_bool);
        let control = &mut self.bots.control;
        // An owner change that landed while the reply was on its way is newer. A failed
        // subscription leaves control unconfirmed, and Take control still offered.
        if control.events == 0 {
            control.controlling = controlling.unwrap_or(false);
        }
        self.read_bot_requests();
    }

    /// Read the bot process's snapshot for its approvals, questions and forms
    /// (`refreshSnapshot`). A read already out is followed by one more.
    fn read_bot_requests(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let Some(process_id) = self.bots.control.process_id.clone() else {
            return;
        };
        if self.bots.control.reading {
            self.bots.control.read_again = true;
            return;
        }
        self.bots.control.reading = true;
        net.send(NetCommand::HttpGet {
            id: format!("bot_snap:{process_id}"),
            path: format!(
                "/api/agents/{}/conversation",
                url_encode_component(&process_id)
            ),
        });
    }

    fn bot_snapshot_reply(&mut self, process_id: &str, ok: bool, result: Option<Value>) {
        if !self.bots.control.holds(process_id) {
            return;
        }
        self.bots.control.reading = false;
        let conv = result
            .filter(|_| ok)
            .and_then(|v| serde_json::from_value::<AgentConversation>(v).ok())
            .filter(|conv| conv.process_id == process_id);
        if let Some(conv) = conv {
            self.bots.control.apply_snapshot(conv.snapshot);
        }
        if std::mem::take(&mut self.bots.control.read_again) {
            self.read_bot_requests();
        }
    }

    /// Send one answer for the request `key`. Only the controller answers, once at a time.
    fn send_bot_interaction(&mut self, key: &str, tool: &str, mut arguments: Value) -> bool {
        if !self.bot_controlling() || self.bots.control.is_responding(key) {
            return false;
        }
        if self.conn == ConnState::Demo {
            self.bots.control.forget(key);
            return true;
        }
        let (Some(net), Some(process_id)) = (
            self.net.clone(),
            self.selected_bot_process().map(str::to_owned),
        ) else {
            return false;
        };
        if let Some(object) = arguments.as_object_mut() {
            object.insert("process_id".into(), Value::String(process_id));
        }
        let token = uuid::new_v4();
        self.bots.error = None;
        self.bots.control.requests.responding.insert(key.to_owned());
        self.bots.control.replies.insert(token.clone(), key.to_owned());
        net.send(NetCommand::Rpc {
            id: format!("bot_reply:{token}"),
            tool: tool.into(),
            arguments,
        });
        true
    }

    /// A reply landed: an accepted answer's card goes, a refused one stays to try again.
    /// Either way the snapshot is read again (`respond` then `refreshSnapshot`).
    fn bot_interaction_reply(&mut self, token: &str, ok: bool, error: Option<String>) {
        let Some(key) = self.bots.control.replies.remove(token) else {
            return;
        };
        self.bots.control.requests.responding.remove(&key);
        if ok {
            self.bots.control.forget(&key);
        } else {
            self.bots.error = Some(error.unwrap_or_else(|| "Could not send reply".into()));
        }
        self.read_bot_requests();
    }

    /// `replyPermission`: Deny (with any feedback), Always allow or Allow once.
    pub fn reply_bot_permission(&mut self, request_id: &str, choice: PermissionChoice) {
        if self.bots.control.permission().is_none_or(|p| p.id != request_id) {
            return;
        }
        let note = self
            .bots
            .control
            .requests
            .reject_notes
            .get(request_id)
            .map(|note| note.text.trim().to_owned())
            .unwrap_or_default();
        let mut arguments = serde_json::json!({ "request_id": request_id, "reply": choice });
        if choice == PermissionChoice::Reject && !note.is_empty() {
            arguments["message"] = Value::String(note);
        }
        self.send_bot_interaction(request_id, "patterm:agent:permission", arguments);
    }

    /// Show one question of a multi-question card.
    pub fn bot_question_go(&mut self, request_id: &str, step: usize) {
        self.bots
            .control
            .requests
            .question_step
            .insert(request_id.to_owned(), step);
    }

    /// The question card's Send: show the first unanswered question, or reply. A choice form
    /// shown as questions submits as the form.
    pub fn send_bot_question(&mut self, request: &QuestionRequest) {
        let ui = &self.bots.control.requests;
        let unanswered = request.questions.iter().position(|q| !ui.ready(request, q));
        if let Some(index) = unanswered {
            self.bot_question_go(&request.id, index);
            self.bots
                .control
                .requests
                .question_attempted
                .insert(request.id.clone());
            return;
        }
        self.bots.control.requests.question_attempted.remove(&request.id);
        if let Some(form) = self.bots.control.find_form(&request.id) {
            self.submit_bot_form(&form);
            return;
        }
        if !self.bots.control.questions().iter().any(|q| q.id == request.id) {
            return;
        }
        let answers = self.bots.control.requests.question_answers(request);
        if let Some(question) = request
            .questions
            .iter()
            .zip(&answers)
            .find(|(q, a)| a.is_empty() && q.optional != Some(true))
            .map(|(q, _)| q)
        {
            self.bots.error = Some(format!("Answer \"{}\" before replying.", question.question));
            return;
        }
        self.send_bot_interaction(
            &request.id,
            "patterm:agent:question",
            serde_json::json!({ "request_id": request.id, "answers": answers }),
        );
    }

    /// Enter in a typed answer: the next question, or Send on the last.
    pub fn bot_question_advance(&mut self, request: &QuestionRequest) {
        let step = self.bots.control.requests.question_step(request);
        if step + 1 >= request.questions.len() {
            self.send_bot_question(request);
        } else {
            self.bot_question_go(&request.id, step + 1);
        }
    }

    /// `replyForm`: accept with the typed answer, or say what is missing.
    fn submit_bot_form(&mut self, form: &FormRequest) {
        match build_form_answer(&self.bots.control.requests, form) {
            Ok(answer) => {
                self.bots.control.requests.form_errors.remove(&form.id);
                self.send_bot_interaction(
                    &form.id,
                    "patterm:agent:form",
                    serde_json::json!({
                        "form_id": form.id,
                        "action": FormChoice::Accept,
                        "answer": answer,
                    }),
                );
            }
            Err(error) => {
                self.bots
                    .control
                    .requests
                    .form_errors
                    .insert(form.id.clone(), error);
            }
        }
    }

    /// `declineForm`.
    pub fn decline_bot_form(&mut self, form_id: &str) {
        if self.bots.control.find_form(form_id).is_none() {
            return;
        }
        self.send_bot_interaction(
            form_id,
            "patterm:agent:form",
            serde_json::json!({ "form_id": form_id, "action": FormChoice::Decline, "answer": {} }),
        );
    }
}

/// `GET /api/bots/state` (`BotStates`), entry by entry.
fn parse_states(value: &Value) -> (Vec<BotRelayState>, Vec<BotPresence>) {
    let list = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
    };
    let states = list("bots")
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect();
    let presences = list("presences")
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect();
    (states, presences)
}

/// The `GET /api/settings/bots` body, flattened the way `BotsOverview` is.
#[derive(Debug, Default)]
struct BotsOverviewWire {
    bots: Vec<Bot>,
    states: Vec<BotState>,
    remote: Vec<Bot>,
}

/// Read the overview entry by entry, so one odd bot or state never blanks the whole list.
/// `None` only when the body is not an object at all.
fn parse_overview(value: &Value) -> Option<BotsOverviewWire> {
    let object = value.as_object()?;
    let list = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    };
    Some(BotsOverviewWire {
        bots: list("bots").filter_map(parse_bot).collect(),
        states: list("states").filter_map(parse_state).collect(),
        remote: list("remote").filter_map(parse_bot).collect(),
    })
}

/// A bot, falling back to field-by-field parsing when any optional or newer enum field
/// (such as `voice`, `discord`, `purview`, or a saved face part) doesn't match the strict wire type.
fn parse_bot(value: &Value) -> Option<Bot> {
    if let Ok(bot) = serde_json::from_value::<Bot>(value.clone()) {
        return Some(bot);
    }
    let object = value.as_object()?;
    let id = object.get("id").and_then(Value::as_str)?.to_owned();
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&id)
        .to_owned();
    fn field_or<T: serde::de::DeserializeOwned>(
        object: &serde_json::Map<String, Value>,
        key: &str,
        fallback: T,
    ) -> T {
        object
            .get(key)
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or(fallback)
    }
    let opt_str = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(Bot {
        id,
        name,
        host: opt_str("host"),
        harness: field_or(
            object,
            "harness",
            patterm_protocol::harnesses::HarnessId::Codex,
        ),
        model: opt_str("model"),
        reasoning: opt_str("reasoning"),
        service_tier: opt_str("serviceTier"),
        avatar: parse_avatar(object.get("avatar")),
        purview: field_or(object, "purview", BotPurview::None),
        instructions: opt_str("instructions").unwrap_or_default(),
        enabled: object
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        memory: object
            .get("memory")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        memory_budget_tokens: object
            .get("memoryBudgetTokens")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(4000),
        voice: field_or(object, "voice", Default::default()),
        digests: object
            .get("digests")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        focus: object
            .get("focus")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        requests: object
            .get("requests")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        discord: field_or(object, "discord", Default::default()),
        pinned: object
            .get("pinned")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// `BotAvatar`, with the assistant's face standing in for any missing or unknown part.
fn parse_avatar(value: Option<&Value>) -> BotAvatar {
    let field = |key: &str| value.and_then(|v| v.get(key)).cloned();
    let text = |key: &str| field(key).and_then(|v| v.as_str().map(str::to_owned));
    BotAvatar {
        kind: field("kind")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        look: parse_look(value.and_then(|v| v.get("look"))),
        emoji: text("emoji"),
        picture: text("picture"),
    }
}

/// `ProfileLook`, part by part over `default_assistant_look()`.
fn parse_look(value: Option<&Value>) -> ProfileLook {
    fn part<T: serde::de::DeserializeOwned>(value: Option<&Value>, key: &str, slot: &mut T) {
        if let Some(parsed) = value
            .and_then(|v| v.get(key))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            *slot = parsed;
        }
    }
    let mut look = default_assistant_look();
    part(value, "color", &mut look.color);
    part(value, "shape", &mut look.shape);
    part(value, "finish", &mut look.finish);
    part(value, "marking", &mut look.marking);
    part(value, "eyes", &mut look.eyes);
    part(value, "mouth", &mut look.mouth);
    part(value, "cheeks", &mut look.cheeks);
    part(value, "hat", &mut look.hat);
    part(value, "accent", &mut look.accent);
    part(value, "idle", &mut look.idle);
    look
}

/// A bot's live session, in the server's snake_case or a camelCase client's shape.
fn parse_state(value: &Value) -> Option<BotState> {
    let text = |snake: &str, camel: &str| {
        value
            .get(snake)
            .or_else(|| value.get(camel))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    Some(BotState {
        bot_id: text("bot_id", "botId")?,
        process_id: text("process_id", "processId"),
        session_id: text("session_id", "sessionId"),
    })
}

fn item_from_bot(bot: Bot, state: Option<&BotState>, is_remote: bool) -> BotItem {
    let assistant = is_assistant_id(&bot.id);
    let (scope_label, cross_project) = match &bot.purview {
        BotPurview::All => ("All projects".to_owned(), true),
        BotPurview::None => ("No projects".to_owned(), false),
        BotPurview::Projects { project_ids } => {
            let label = match project_ids.len() {
                0 => "No projects".to_owned(),
                1 => "1 project".to_owned(),
                n => format!("{n} projects"),
            };
            (label, false)
        }
    };
    let initial = bot
        .name
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "B".into());

    BotItem {
        id: bot.id.clone(),
        name: bot.name.clone(),
        host: bot
            .host
            .clone()
            .or_else(|| is_remote.then(|| "paired host".into())),
        harness: bot.harness.as_str().to_owned(),
        model: bot.model.clone(),
        reasoning: bot.reasoning.clone(),
        assistant,
        enabled: bot.enabled,
        // `bot.pinned` alone, as the rail reads it (`SidebarModeRail.vue`).
        pinned: bot.pinned,
        remote: is_remote || bot.host.is_some(),
        scope_label,
        cross_project,
        accent: accent_for(&bot.id),
        initial,
        process_id: state.and_then(|s| s.process_id.clone()),
        session_id: state.and_then(|s| s.session_id.clone()),
        activity: if state.and_then(|s| s.process_id.as_ref()).is_some() {
            "idle".into()
        } else {
            "dead".into()
        },
    }
}

fn stub_bot_from_session(session: &BotSessionEntry) -> BotItem {
    let id = session.bot_id.clone().unwrap_or_else(|| "assistant".into());
    let assistant = is_assistant_id(&id);
    BotItem {
        id: id.clone(),
        name: session.title.clone(),
        host: session.host.clone(),
        harness: session.harness.clone(),
        model: session.model.clone(),
        reasoning: None,
        assistant,
        enabled: true,
        // No settings yet: the assistant keeps its rail shortcut until they arrive.
        pinned: assistant,
        remote: session.host.is_some(),
        scope_label: if assistant {
            "All projects".to_owned()
        } else {
            "Its projects".to_owned()
        },
        cross_project: assistant,
        accent: accent_for(&id),
        initial: session
            .title
            .trim()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "B".into()),
        process_id: (!session.exited && !session.process_id.is_empty())
            .then(|| session.process_id.clone()),
        session_id: Some(session.id.clone()),
        activity: if session.exited {
            "dead".into()
        } else if session.activity.is_empty() {
            "idle".into()
        } else {
            session.activity.clone()
        },
    }
}

fn is_assistant_id(id: &str) -> bool {
    id == ASSISTANT_BOT_ID || id.rsplit(':').next() == Some(ASSISTANT_BOT_ID)
}

/// Remote bot IDs are host-qualified (`workstation:assistant`) while a relay
/// state event names the bot as the owning host saved it (`assistant`).
fn bot_ids_match(item_id: &str, state_id: &str) -> bool {
    item_id == state_id || item_id.rsplit(':').next() == Some(state_id)
}

fn accent_for(id: &str) -> usize {
    let hash = id.bytes().fold(0u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(byte as u32)
    });
    (hash % 6) as usize
}

fn chat_row_from_message(m: Message, streaming: bool) -> ChatRow {
    super::chat_row::from_message(m, streaming)
}

// ---------------------------------------------------------------------------
// Offline demo fixtures
// ---------------------------------------------------------------------------

impl BotsState {
    pub fn demo() -> Self {
        let bots = vec![
            demo_bot(
                "assistant",
                "Patterm Assistant",
                None,
                "codex",
                Some("gpt-5.4"),
                false,
                "All projects",
                true,
                0,
                "working",
                Some("bot_proc_assistant"),
                Some("bot_sess_assistant"),
            ),
            demo_bot(
                "catwalk",
                "Catwalk",
                None,
                "claude",
                Some("claude-opus-4-6"),
                false,
                "3 projects",
                false,
                2,
                "idle",
                Some("bot_proc_catwalk"),
                Some("bot_sess_catwalk"),
            ),
            demo_bot(
                "workstation:sentinel",
                "Sentinel",
                Some("workstation"),
                "codex",
                Some("gpt-5.4"),
                false,
                "All projects",
                true,
                4,
                "permission",
                Some("bot_proc_sentinel"),
                Some("bot_sess_sentinel"),
            ),
        ];

        let mut conversations = HashMap::new();
        conversations.insert("assistant".into(), demo_assistant_timeline());
        conversations.insert("catwalk".into(), demo_catwalk_timeline());
        conversations.insert("workstation:sentinel".into(), demo_sentinel_timeline());

        let mut pages = HashMap::new();
        for id in ["assistant", "catwalk", "workstation:sentinel"] {
            pages.insert(
                id.to_owned(),
                TimelinePage {
                    loaded: true,
                    ..TimelinePage::default()
                },
            );
        }

        let mut work_log = HashMap::new();
        work_log.insert("assistant".into(), demo_assistant_work_log());
        work_log.insert("catwalk".into(), demo_catwalk_work_log());

        let mut presences = HashMap::new();
        presences.insert(
            "assistant".into(),
            BotPresence {
                bot_id: "assistant".into(),
                active: true,
                category: Some(BotPresenceCategory::Lookup),
                emoji: Some("🔎".into()),
                label: Some("Checking PR #322".into()),
            },
        );

        let mut avatars = HashMap::new();
        avatars.insert(
            "assistant".into(),
            BotAvatar {
                kind: BotAvatarKind::Face,
                look: default_assistant_look(),
                emoji: None,
                picture: None,
            },
        );
        avatars.insert(
            "catwalk".into(),
            demo_avatar(BotAvatarKind::Face, FaceColor::Violet),
        );
        avatars.insert(
            "workstation:sentinel".into(),
            demo_avatar(BotAvatarKind::Face, FaceColor::Teal),
        );
        let mut focus = HashMap::new();
        focus.insert("assistant".into(), (true, false));

        Self {
            bots,
            selected_bot_id: Some("assistant".into()),
            conversations,
            pages,
            presences,
            avatars,
            focus,
            work_log,
            loaded: true,
            ..Self::live()
        }
    }
}

/// A stored demo message `minutes_ago` before now.
fn demo_message(
    id: &str,
    bot_id: &str,
    role: BotMessageRole,
    channel: BotMessageChannel,
    text: &str,
    minutes_ago: i64,
) -> WireMessage {
    let now = super::routines::now_secs();
    WireMessage {
        id: id.into(),
        bot_id: bot_id.into(),
        role,
        channel,
        text: text.into(),
        metadata: serde_json::Map::new(),
        session_id: None,
        turn_started_at: None,
        created_at: super::routines::format_iso(now - minutes_ago * 60),
    }
}

fn demo_assistant_timeline() -> Vec<BotMessage> {
    use BotMessageChannel::{Discord, Patterm, Voice};
    use BotMessageRole::{Bot, Event, User};
    let b = "assistant";
    let mut call_ended = demo_message("bot-a0", b, Event, Voice, "Voice call · 4 min", 180);
    call_ended
        .metadata
        .insert("status".into(), Value::String("ended".into()));
    let mut rows: Vec<BotMessage> = vec![
        call_ended,
        demo_message(
            "bot-a1",
            b,
            User,
            Patterm,
            "Morning. Is the release checklist green? Summarise anything still open.",
            95,
        ),
        demo_message(
            "bot-a2",
            b,
            Bot,
            Patterm,
            "## Release status\n\nTwo items are still open:\n\n1. **Grouped bot chat** — PR #321 is green and waiting on a review.\n2. **Changelog entry** — drafted, not merged.\n\nEverything else on the checklist has landed.",
            93,
        ),
        demo_message("bot-a3", b, User, Discord, "Any news on #322?", 40),
        demo_message(
            "bot-a4",
            b,
            Bot,
            Discord,
            "Still in review. I'll ping you here when it merges.",
            39,
        ),
        demo_message("bot-a5", b, User, Patterm, "Nice. Ping me when the last one lands.", 12),
        demo_message(
            "bot-a6",
            b,
            Bot,
            Patterm,
            "Watching PR #322 now — I'll report the moment it merges.",
            11,
        ),
    ]
    .into_iter()
    .map(BotMessage::stored)
    .collect();
    let mut failed = BotMessage::local(
        b,
        "demo-failed-1",
        "Also rebase the bots branch on main.",
        super::routines::format_iso(super::routines::now_secs() - 120),
    );
    failed.send = SendState::Failed;
    failed.error = Some("Connection dropped before the message was accepted.".into());
    rows.push(failed);
    rows
}

fn demo_catwalk_timeline() -> Vec<BotMessage> {
    use BotMessageChannel::Patterm;
    use BotMessageRole::{Bot, User};
    let b = "catwalk";
    vec![
        demo_message(
            "bot-c1",
            b,
            User,
            Patterm,
            "Review the grouped bot chat slice when it lands, then tell me what you'd change.",
            40,
        ),
        demo_message(
            "bot-c4",
            b,
            Bot,
            Patterm,
            "## Review notes\n\n- Grouped turns read cleanly without avatars.\n- Retry sits under the failed bubble, not in the composer.\n- One nit: keep the tool-group disclosure muted until it is open.\n\nNothing blocking.",
            38,
        ),
    ]
    .into_iter()
    .map(BotMessage::stored)
    .collect()
}

fn demo_sentinel_timeline() -> Vec<BotMessage> {
    use BotMessageChannel::Patterm;
    use BotMessageRole::{Bot, User};
    let b = "workstation:sentinel";
    vec![
        demo_message(
            "bot-s1",
            b,
            User,
            Patterm,
            "Check the deploy window on workstation and wake me if it moves.",
            7,
        ),
        demo_message(
            "bot-s2",
            b,
            Bot,
            Patterm,
            "I need permission to read the workstation deploy log before I can confirm the window. Approve it and I'll continue.",
            6,
        ),
    ]
    .into_iter()
    .map(BotMessage::stored)
    .collect()
}

fn demo_assistant_work_log() -> Vec<ChatRow> {
    vec![
        demo_row(
            "wl-a1",
            Role::User,
            MessageKind::Text,
            "Morning. Is the release checklist green? Summarise anything still open.",
        ),
        demo_row(
            "wl-a2",
            Role::Assistant,
            MessageKind::Reasoning,
            "The checklist lives in docs, and open PRs answer the rest. Read both before answering.",
        ),
        demo_tool(
            "wl-a3",
            "Read",
            "docs/release-checklist.md",
            None,
            "# Release checklist\n\n- [x] Protocol serde parity\n- [x] WebGL2 terminal pass\n- [ ] Grouped bot chat\n- [ ] Changelog entry",
        ),
        demo_tool(
            "wl-a4",
            "Run",
            "gh pr list --state open",
            Some("gh pr list --state open"),
            "321  fix(ui): bot avatar rings      open\n322  feat(ui): timer suffix filter   open",
        ),
        demo_row(
            "wl-a5",
            Role::Assistant,
            MessageKind::Text,
            "Two items are still open: the grouped bot chat and the changelog entry.",
        ),
    ]
}

fn demo_catwalk_work_log() -> Vec<ChatRow> {
    vec![
        demo_tool(
            "wl-c2",
            "Read",
            "ui/crates/patterm-ui/src/views/bots.rs",
            None,
            "bot chat view: grouped turns, no avatars, retry row",
        ),
        demo_tool(
            "wl-c3",
            "Run",
            "cargo check --manifest-path ui/Cargo.toml",
            Some("mbx check --manifest-path ui/Cargo.toml --bin patterm-ui"),
            "Finished `dev` profile in 1.84s\n0 warnings",
        ),
    ]
}

fn demo_row(id: &str, role: Role, kind: MessageKind, text: &str) -> ChatRow {
    ChatRow {
        id: id.into(),
        role,
        kind,
        text: text.into(),
        ..ChatRow::default()
    }
}

fn demo_tool(id: &str, title: &str, target: &str, command: Option<&str>, output: &str) -> ChatRow {
    ChatRow {
        id: id.into(),
        role: Role::Assistant,
        kind: MessageKind::Tool,
        title: Some(title.into()),
        text: output.into(),
        tool_name: Some(title.to_ascii_lowercase()),
        tool_target: Some(target.into()),
        tool_command: command.map(str::to_owned),
        ..ChatRow::default()
    }
}

fn demo_avatar(kind: BotAvatarKind, color: FaceColor) -> BotAvatar {
    BotAvatar {
        kind,
        look: ProfileLook {
            color,
            shape: FaceShape::Squircle,
            finish: FaceFinish::Soft,
            marking: FaceMarking::None,
            eyes: FaceEyes::Dots,
            mouth: FaceMouth::Smile,
            cheeks: false,
            hat: FaceHat::None,
            accent: color,
            idle: FaceIdle::Blink,
        },
        emoji: None,
        picture: None,
    }
}

fn demo_bot(
    id: &str,
    name: &str,
    host: Option<&str>,
    harness: &str,
    model: Option<&str>,
    remote: bool,
    scope_label: &str,
    cross_project: bool,
    accent: usize,
    activity: &str,
    process_id: Option<&str>,
    session_id: Option<&str>,
) -> BotItem {
    BotItem {
        id: id.into(),
        name: name.into(),
        host: host.map(str::to_owned),
        harness: harness.into(),
        model: model.map(str::to_owned),
        reasoning: None,
        assistant: is_assistant_id(id),
        enabled: true,
        pinned: matches!(id, "assistant" | "catwalk"),
        remote: remote || host.is_some(),
        scope_label: scope_label.into(),
        cross_project,
        accent,
        initial: name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "B".into()),
        process_id: process_id.map(str::to_owned),
        session_id: session_id.map(str::to_owned),
        activity: activity.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(value: Value) -> WireMessage {
        parse_wire_message(&value).expect("bot message")
    }

    fn user_msg(id: &str, client: Option<&str>) -> WireMessage {
        let mut metadata = serde_json::json!({});
        if let Some(client) = client {
            metadata["clientMessageId"] = Value::String(client.into());
        }
        wire(serde_json::json!({
            "id": id, "botId": "assistant", "role": "user", "channel": "patterm",
            "text": "hello", "metadata": metadata, "createdAt": "2026-12-11T09:00:00Z"
        }))
    }

    #[test]
    fn demo_has_assistant_and_two_bots() {
        let state = BotsState::demo();
        assert_eq!(state.bots.len(), 3);
        assert_eq!(state.bots[0].id, "assistant");
        assert!(state.bots[0].assistant);
        assert!(state.bots[0].cross_project);
        assert!(state.bots.iter().any(|bot| bot.remote));
    }

    #[test]
    fn selected_conversation_keeps_failed_send() {
        let state = BotsState::demo();
        let failed = state
            .messages()
            .iter()
            .find(|m| m.send == SendState::Failed)
            .expect("failed send");
        assert!(failed.is_local());
        assert_eq!(failed.key(), "demo-failed-1");
    }

    #[test]
    fn real_pinned_flag_comes_from_bot_settings() {
        let overview = serde_json::json!({
            "bots": [
                { "id": "assistant", "name": "Assistant", "pinned": false },
                { "id": "catwalk", "name": "Catwalk", "pinned": true }
            ],
            "states": [], "remote": []
        });
        let mut state = BotsState::live();
        state.apply_overview(parse_overview(&overview).expect("overview"));
        let pinned = |id: &str| state.bots.iter().find(|b| b.id == id).unwrap().pinned;
        assert!(
            !pinned("assistant"),
            "the assistant follows its own setting"
        );
        assert!(pinned("catwalk"));
        state.pin_overrides.insert("catwalk".into(), false);
        state.apply_overview(parse_overview(&overview).unwrap());
        assert!(!state.bots.iter().find(|b| b.id == "catwalk").unwrap().pinned);
    }

    /// The live event lands first, then the send's reply: one row, stored, no duplicate.
    #[test]
    fn optimistic_send_reconciles_by_client_id_once() {
        let mut state = BotsState::live();
        state.push_optimistic("assistant", "c-1", "hello");
        let rows = &state.conversations["assistant"];
        assert_eq!(rows.len(), 1);
        assert!(rows[0].is_local() && rows[0].send == SendState::Pending);

        state.apply_live_message(user_msg("m-1", Some("c-1")));
        state.confirm_send("c-1", user_msg("m-1", Some("c-1")));
        let rows = &state.conversations["assistant"];
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].message.id, "m-1");
        assert_eq!(
            rows[0].key(),
            "c-1",
            "the row keeps its key across the swap"
        );
        assert_eq!(rows[0].send, SendState::Sent);
    }

    /// A peer host that drops client IDs: the reply's copy has none, and the live event
    /// already added it, so the local row just goes.
    #[test]
    fn peer_copy_without_client_id_replaces_the_local_row() {
        let mut state = BotsState::live();
        state.push_optimistic("assistant", "c-2", "hello");
        state.apply_live_message(user_msg("m-2", None));
        state.confirm_send("c-2", user_msg("m-2", None));
        let rows = &state.conversations["assistant"];
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].message.id, "m-2");

        let mut state = BotsState::live();
        state.push_optimistic("assistant", "c-3", "hello");
        state.confirm_send("c-3", user_msg("m-3", None));
        let rows = &state.conversations["assistant"];
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].key(),
            "c-3",
            "the client ID is kept on the stored copy"
        );
    }

    #[test]
    fn failed_send_keeps_its_bubble_and_retries_with_the_same_client_id() {
        let mut app = AppState::demo();
        app.bots.mark_failed("demo-failed-1", "timed out".into());
        let failed = app
            .bots
            .messages()
            .iter()
            .find(|m| m.key() == "demo-failed-1")
            .expect("failed row");
        assert_eq!(failed.send, SendState::Failed);
        assert_eq!(failed.error.as_deref(), Some("timed out"));

        app.retry_bot_message("demo-failed-1");
        let rows = app.bots.messages();
        assert_eq!(
            rows.iter().filter(|m| m.key() == "demo-failed-1").count(),
            1,
            "the retry replaces the bubble rather than adding one"
        );
        let row = rows.iter().find(|m| m.key() == "demo-failed-1").unwrap();
        assert_eq!(row.send, SendState::Sent);
        assert!(!row.is_local());
    }

    #[test]
    fn a_send_says_sending_only_once_it_is_slow() {
        let mut state = BotsState::live();
        state.push_optimistic("assistant", "c-4", "hello");
        let (changed, next) = state.poll_sends(10.0);
        assert!(!changed);
        assert_eq!(next, Some(10.0 + SLOW_SEND_SECS));
        assert!(!state.conversations["assistant"][0].slow);
        let (changed, next) = state.poll_sends(10.8);
        assert!(changed && next.is_none());
        assert!(state.conversations["assistant"][0].slow);
    }

    #[test]
    fn a_send_stays_with_its_bot_when_switching() {
        let mut app = AppState::demo();
        app.select_bot("catwalk");
        app.bots.composer = TextEdit::new("for catwalk");
        app.send_bot_message();
        app.select_bot("assistant");
        assert!(
            app.bots
                .messages()
                .iter()
                .all(|m| m.message.text != "for catwalk")
        );
        app.select_bot("catwalk");
        assert!(
            app.bots
                .messages()
                .iter()
                .any(|m| m.message.text == "for catwalk")
        );
    }

    #[test]
    fn pages_keep_local_rows_and_older_pages_prepend_once() {
        let page = serde_json::json!({
            "messages": [
                { "id": "m-5", "botId": "assistant", "role": "user", "channel": "patterm",
                  "text": "stored", "metadata": { "clientMessageId": "c-5" },
                  "createdAt": "2026-12-11T09:05:00Z" },
                { "id": "m-6", "botId": "assistant", "role": "bot", "channel": "patterm",
                  "text": "hi", "createdAt": "2026-12-11T09:06:00Z" }
            ],
            "hasMore": true,
            "nextBefore": "cursor-1"
        });
        let mut state = BotsState::live();
        state.push_optimistic("assistant", "c-5", "stored");
        state.push_optimistic("assistant", "c-6", "still going");
        let (messages, has_more, next) = parse_page(&page).expect("page");
        state.apply_page("assistant", messages, has_more, next);
        let keys: Vec<_> = state.conversations["assistant"]
            .iter()
            .map(BotMessage::key)
            .collect();
        assert_eq!(
            keys,
            vec!["c-5", "m-6", "c-6"],
            "the stored send replaced its local row"
        );
        let page_state = &state.pages["assistant"];
        assert!(page_state.loaded && page_state.can_load_older());
        assert_eq!(page_state.next_before.as_deref(), Some("cursor-1"));

        let older = serde_json::json!({
            "messages": [
                { "id": "m-1", "botId": "assistant", "role": "bot", "channel": "patterm",
                  "text": "earlier", "metadata": {}, "createdAt": "2026-12-10T09:00:00Z" },
                { "id": "m-6", "botId": "assistant", "role": "bot", "channel": "patterm",
                  "text": "hi", "metadata": {}, "createdAt": "2026-12-11T09:06:00Z" }
            ],
            "hasMore": false
        });
        let (messages, has_more, next) = parse_page(&older).expect("older");
        state.apply_older("assistant", messages, has_more, next);
        let ids: Vec<_> = state.conversations["assistant"]
            .iter()
            .map(|m| m.message.id.as_str())
            .collect();
        assert_eq!(ids[0], "m-1");
        assert_eq!(ids.iter().filter(|id| **id == "m-6").count(), 1);
        assert!(!state.pages["assistant"].can_load_older());
    }

    #[test]
    fn discord_and_voice_messages_carry_their_metadata() {
        let voice = BotMessage::stored(wire(serde_json::json!({
            "id": "v-1", "botId": "assistant", "role": "event", "channel": "voice",
            "text": "Voice call started", "metadata": { "status": "active" },
            "createdAt": "2026-12-11T09:00:00Z"
        })));
        assert!(voice.is_voice_marker() && voice.voice_active());

        let discord = BotMessage::stored(wire(serde_json::json!({
            "id": "d-1", "botId": "assistant", "role": "user", "channel": "discord",
            "text": "ping", "metadata": { "attachments": [
                { "name": "notes.md" }, { "path": "/tmp/shot.png" }, {}
            ] },
            "createdAt": "2026-12-11T09:00:00Z"
        })));
        assert!(discord.is_discord() && !discord.is_voice_marker());
        assert_eq!(
            discord.attachment_names(),
            vec!["notes.md", "shot.png", "Attachment"]
        );
    }

    #[test]
    fn live_events_upsert_messages_without_duplicates() {
        let mut app = AppState::demo();
        let event = serde_json::json!({ "type": "message", "message": {
            "id": "live-1", "botId": "catwalk", "role": "bot", "channel": "patterm",
            "text": "first", "metadata": {}, "createdAt": "2026-12-11T09:00:00Z"
        }});
        assert!(app.bots_on_server_push("assistant-event", event.clone()));
        assert!(app.bots_on_server_push("assistant-event", event));
        let mut updated = serde_json::json!({ "type": "message_updated", "message": {
            "id": "live-1", "botId": "catwalk", "role": "bot", "channel": "patterm",
            "text": "edited", "metadata": {}, "createdAt": "2026-12-11T09:00:00Z"
        }});
        app.bots_on_server_push("assistant-event", updated.take());
        let rows: Vec<_> = app.bots.conversations["catwalk"]
            .iter()
            .filter(|m| m.message.id == "live-1")
            .collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].message.text, "edited");
        assert_eq!(app.bot_preview("catwalk").as_deref(), Some("edited"));
    }

    /// PR #321: a background turn (`working`) leaves the ring still; only presence turns it.
    #[test]
    fn responding_needs_live_presence_not_background_work() {
        let mut app = AppState::demo();
        app.bots.presences.clear();
        let catwalk = app
            .bots
            .bots
            .iter_mut()
            .find(|b| b.id == "catwalk")
            .unwrap();
        catwalk.activity = "working".into();
        let catwalk = catwalk.clone();
        assert!(
            app.bots.is_working(&catwalk),
            "Stop still shows for the turn"
        );
        assert!(
            !app.bot_responding("catwalk"),
            "background work doesn't spin the ring"
        );

        let presence = serde_json::json!({ "type": "presence", "presence": {
            "botId": "catwalk", "active": true, "category": "replying", "label": "Replying"
        }});
        app.bots_on_server_push("assistant-event", presence);
        assert!(app.bot_responding("catwalk"));
        assert_eq!(
            app.bots
                .responding_presence("catwalk")
                .and_then(|p| p.label.as_deref()),
            Some("Replying")
        );

        app.bots
            .bots
            .iter_mut()
            .find(|b| b.id == "catwalk")
            .unwrap()
            .activity = "dead".into();
        assert!(
            !app.bot_responding("catwalk"),
            "an exited bot never responds"
        );
        assert!(!app.bot_responding("nobody"));
    }

    #[test]
    fn presence_snapshot_never_undoes_a_newer_event() {
        let mut state = BotsState::demo();
        let seen = state.presence_events.clone();
        state.apply_presence(BotPresence {
            bot_id: "catwalk".into(),
            active: true,
            category: None,
            emoji: None,
            label: None,
        });
        let stale = |id: &str| BotPresence {
            bot_id: id.into(),
            active: false,
            category: None,
            emoji: None,
            label: None,
        };
        state.apply_presence_snapshot(vec![stale("catwalk"), stale("assistant")], &seen);
        assert!(state.presences["catwalk"].active, "the newer event stands");
        assert!(
            !state.presences["assistant"].active,
            "the snapshot clears a missed close"
        );

        let value = serde_json::json!({
            "bots": [{ "bot_id": "catwalk", "enabled": true, "process_id": "p",
                "voice": { "available": false, "active": false },
                "focus": { "enabled": true, "since": null, "pending": 0, "allowed": true } }],
            "presences": [{ "botId": "catwalk", "active": false }]
        });
        let (states, presences) = parse_states(&value);
        assert_eq!(states.len(), 1);
        assert_eq!(presences.len(), 1);
    }

    #[test]
    fn work_log_drawer_opens_closes_and_resets_on_bot_switch() {
        let mut app = AppState::demo();
        assert!(!app.bots.work_log_open);
        app.bots.menu_open = true;
        app.open_bot_work_log();
        assert!(app.bots.work_log_open && !app.bots.menu_open);
        assert!(!app.bots.work_log_rows().is_empty());
        assert!(app.close_bot_work_log());
        assert!(
            !app.close_bot_work_log(),
            "a second Escape has nothing to close"
        );

        app.open_bot_work_log();
        app.select_bot("catwalk");
        assert!(!app.bots.work_log_open, "switching bots closes the drawer");

        app.bots
            .bots
            .iter_mut()
            .find(|b| b.id == "catwalk")
            .unwrap()
            .process_id = None;
        app.open_bot_work_log();
        assert!(!app.bots.work_log_open, "no process, no Work log");

        app.toggle_bot_work_log_row("grp");
        assert!(app.bots.expanded_rows.contains("grp"));
        app.toggle_bot_work_log_row("grp");
        assert!(!app.bots.expanded_rows.contains("grp"));
    }

    #[test]
    fn remote_assistant_matches_unqualified_state() {
        assert!(bot_ids_match("workstation:assistant", "assistant"));
        assert!(!bot_ids_match("workstation:sentinel", "assistant"));
    }

    fn voice_call(id: &str) -> VoiceCall {
        VoiceCall::new(id.into(), "assistant".into(), "bot_proc_assistant".into())
    }

    fn connected_voice(id: &str) -> VoiceCall {
        let mut call = voice_call(id);
        call.status = VoiceStatus::Connected;
        call
    }

    #[test]
    fn voice_phase_follows_connection_mute_and_work() {
        let mut call = voice_call("call-1");
        assert_eq!(call.phase(false), VoicePhase::Connecting);
        assert_eq!(VoicePhase::Connecting.label(), "Connecting…");
        call.status = VoiceStatus::Connected;
        assert_eq!(call.phase(false), VoicePhase::Listening);
        assert_eq!(call.phase(true), VoicePhase::Working);
        call.muted = true;
        assert_eq!(call.phase(true), VoicePhase::Muted, "the user's mute wins");
        assert_eq!(VoicePhase::Muted.hint(), "Your microphone is off");
        call.status = VoiceStatus::Failed;
        call.muted = false;
        assert_eq!(call.phase(true), VoicePhase::Failed);
        assert_eq!(VoicePhase::Failed.label(), "Voice stopped");
        call.status = VoiceStatus::Ended;
        assert_eq!(call.phase(false), VoicePhase::Ended);
    }

    #[test]
    fn a_late_server_close_cannot_end_a_newer_call() {
        let mut app = AppState::demo();
        app.bots.voice = Some(connected_voice("new-call"));
        app.bots_on_server_push(
            "assistant-event",
            serde_json::json!({
                "type": "realtime", "bot_id": "assistant",
                "method": "thread/realtime/closed",
                "params": { "call_id": "old-call" }
            }),
        );
        assert_eq!(
            app.bots.voice.as_ref().unwrap().status,
            VoiceStatus::Connected,
            "an older call's close is ignored"
        );

        app.bots_on_server_push(
            "assistant-event",
            serde_json::json!({
                "type": "realtime", "bot_id": "assistant",
                "method": "thread/realtime/closed",
                "params": { "call_id": "new-call" }
            }),
        );
        assert_eq!(app.bots.voice.as_ref().unwrap().status, VoiceStatus::Ended);
    }

    #[test]
    fn voice_transcript_and_errors_land_on_the_open_call() {
        let mut app = AppState::demo();
        app.bots.voice = Some(connected_voice("call-1"));
        app.bots_on_server_push(
            "assistant-event",
            serde_json::json!({
                "type": "realtime", "bot_id": "assistant",
                "method": "thread/realtime/transcript/done",
                "params": { "text": "  I shipped it.  " }
            }),
        );
        let call = app.bots.voice.as_ref().unwrap();
        assert_eq!(call.caption, "I shipped it.");
        assert_eq!(call.status, VoiceStatus::Connected);

        app.bots_on_server_push(
            "assistant-event",
            serde_json::json!({
                "type": "realtime", "bot_id": "assistant",
                "method": "thread/realtime/error",
                "params": { "message": "The realtime session failed" }
            }),
        );
        let call = app.bots.voice.as_ref().unwrap();
        assert_eq!(call.failure, "The realtime session failed");
        assert_eq!(
            call.status,
            VoiceStatus::Connected,
            "a reported error does not hang up by itself"
        );

        // Another bot's events never touch this call.
        app.bots_on_server_push(
            "assistant-event",
            serde_json::json!({
                "type": "realtime", "bot_id": "catwalk",
                "method": "thread/realtime/error",
                "params": { "message": "other bot" }
            }),
        );
        assert_eq!(
            app.bots.voice.as_ref().unwrap().failure,
            "The realtime session failed"
        );
    }

    #[test]
    fn a_call_without_an_answer_fails_with_the_bot_name() {
        let mut app = AppState::demo();
        app.bots.voice = Some(voice_call("call-1"));
        app.voice_on_start_reply(
            "call-1",
            true,
            Some(serde_json::json!({ "sdp": null })),
            None,
        );
        let call = app.bots.voice.as_ref().unwrap();
        assert_eq!(call.status, VoiceStatus::Failed);
        assert!(
            call.failure.contains("Patterm Assistant"),
            "{}",
            call.failure
        );
        assert!(call.failure.contains("did not answer"), "{}", call.failure);
    }

    #[test]
    fn a_start_error_fails_the_call_and_releases_it() {
        let mut app = AppState::demo();
        app.bots.voice = Some(voice_call("call-1"));
        app.voice_on_start_reply(
            "call-1",
            false,
            None,
            Some("Microphone access was not allowed".into()),
        );
        let call = app.bots.voice.as_ref().unwrap();
        assert_eq!(call.status, VoiceStatus::Failed);
        assert!(call.failure.contains("microphone") || call.failure.contains("Microphone"));
    }

    #[test]
    fn replacing_the_bot_process_ends_voice() {
        let mut app = AppState::demo();
        app.bots.voice_available.insert("assistant".into(), true);
        app.bots.voice = Some(connected_voice("call-1"));
        app.bots.bots.iter_mut().find(|b| b.id == "assistant").unwrap().process_id = Some("replacement".into());
        assert!(app.voice_reconcile());
        assert!(app.bots.voice.is_none());
    }

    #[test]
    fn losing_voice_or_a_stopped_bot_closes_the_pane() {
        let mut app = AppState::demo();
        app.bots.voice_available.insert("assistant".into(), true);
        app.bots.voice = Some(connected_voice("call-1"));
        assert!(!app.voice_reconcile(), "live with voice keeps the call");

        app.bots.voice_available.insert("assistant".into(), false);
        assert!(app.voice_reconcile());
        assert!(app.bots.voice.is_none());
    }

    #[test]
    fn relay_state_that_beats_the_bot_list_is_applied_when_it_lands() {
        let mut state = BotsState::live();
        let value = serde_json::json!({ "bots": [{
            "bot_id": "newbot", "enabled": true, "process_id": "p1",
            "voice": { "available": true, "active": false },
            "focus": { "enabled": false, "since": null, "pending": 0, "allowed": true }
        }], "presences": [] });
        let (states, _) = parse_states(&value);
        assert!(!state.apply_live_state(states[0].clone()));
        assert!(
            !state.voice_available.contains_key("newbot"),
            "nothing is listed yet, so the state waits"
        );

        let mut item = BotsState::demo().bots[0].clone();
        item.id = "newbot".into();
        state.bots.push(item);
        state.apply_pending_states();
        assert_eq!(state.voice_available.get("newbot"), Some(&true));
        assert_eq!(
            state
                .bots
                .iter()
                .find(|bot| bot.id == "newbot")
                .and_then(|bot| bot.process_id.as_deref()),
            Some("p1")
        );
    }

    #[test]
    fn a_newer_push_state_beats_an_older_snapshot() {
        let mut app = AppState::demo();
        app.bots.relay_seen = Some(app.bots.relay_events.clone());
        app.bots_on_server_push(
            "assistant-event",
            serde_json::json!({ "type": "state", "state": {
                "bot_id": "assistant", "enabled": true, "process_id": "p1",
                "voice": { "available": true, "active": true },
                "focus": { "enabled": false, "since": null, "pending": 0, "allowed": true }
            }}),
        );
        assert!(app.bot_voice_available("assistant"));

        app.bots_on_net_reply(
            "bot_states",
            true,
            Some(serde_json::json!({ "bots": [{
                "bot_id": "assistant", "enabled": true, "process_id": "p1",
                "voice": { "available": false, "active": false },
                "focus": { "enabled": false, "since": null, "pending": 0, "allowed": true }
            }], "presences": [] })),
            None,
        );
        assert!(
            app.bot_voice_available("assistant"),
            "the snapshot read before the push cannot turn voice off"
        );
    }

    #[test]
    fn only_muting_a_connected_call_is_allowed() {
        let mut app = AppState::demo();
        app.bots.voice = Some(voice_call("call-1"));
        app.toggle_bot_voice_mute();
        assert!(
            !app.bots.voice.as_ref().unwrap().muted,
            "Mute is disabled until the peer connects"
        );
        app.bots.voice.as_mut().unwrap().status = VoiceStatus::Connected;
        app.toggle_bot_voice_mute();
        assert!(app.bots.voice.as_ref().unwrap().muted);
        app.toggle_bot_voice_mute();
        assert!(!app.bots.voice.as_ref().unwrap().muted);
    }

    fn requests_snapshot() -> Snapshot {
        serde_json::from_value(serde_json::json!({
            "revision": 1, "status": "permission", "messages": [], "tasks": [], "queue": [],
            "controls": { "selectors": [], "commands": [] },
            "permissions": [{
                "id": "perm", "action": "Run fixture.sh", "resources": ["fixture.sh"],
                "always": false, "feedback": true
            }],
            "questions": [{ "id": "q1", "questions": [{
                "key": "k", "question": "Which one?", "multiple": false, "custom": true,
                "options": [{ "label": "A" }, { "label": "B" }]
            }] }],
            "forms": [
                { "id": "form1", "title": "Colour", "declinable": true, "fields": [
                    { "key": "colour", "type": "string", "title": "Colour", "required": true,
                      "custom": false, "when": [], "defaultValue": "blue",
                      "options": [{ "value": "red", "label": "Red" }, { "value": "blue", "label": "Blue" }] },
                    { "key": "shade", "type": "multiselect", "title": "Shade", "required": true,
                      "custom": false, "when": [{ "key": "colour", "op": "eq", "value": "red" }],
                      "options": [{ "value": "dark", "label": "Dark" }] }
                ] },
                { "id": "form2", "title": "Port", "fields": [
                    { "key": "port", "type": "integer", "required": true, "options": [],
                      "custom": false, "when": [] }
                ] }
            ]
        }))
        .expect("snapshot")
    }

    /// The demo app with the Assistant running as `proc_bot` on a live connection.
    fn live_bot() -> AppState {
        let mut app = AppState::demo();
        app.conn = ConnState::Live;
        app.bots.selected_bot_id = Some("assistant".into());
        let bot = app.bots.bots.iter_mut().find(|b| b.id == "assistant").unwrap();
        bot.process_id = Some("proc_bot".into());
        bot.enabled = true;
        app.bots.control.reset(Some("proc_bot".into()));
        app
    }

    #[test]
    fn control_follows_the_owner_and_guards_writes_without_claiming() {
        let mut app = live_bot();
        assert!(
            !app.bot_controlling() && app.bot_observing(),
            "a pending subscription fails closed and offers Take control"
        );
        // An owner change while the subscription was out beats its reply.
        app.bots_on_control_change("proc_bot", false);
        app.bot_subscribed("proc_bot", true, Some(&serde_json::json!({ "controlling": true })));
        assert!(app.bot_observing() && !app.bot_controlling());
        app.bots_on_control_change("proc_other", true);
        assert!(app.bot_observing(), "another process's owner doesn't matter");

        app.bots.composer = TextEdit::new("hello");
        app.send_bot_message();
        assert_eq!(app.bots.composer.text, "hello", "an observer doesn't send");
        app.bots.bots.iter_mut().find(|b| b.id == "assistant").unwrap().activity = "working".into();
        app.interrupt_bot();
        assert_eq!(app.bots.selected().unwrap().activity, "working", "nor stops");
        app.restart_bot(false);
        assert!(!app.bots.busy, "nor restarts");
        assert!(app.bots.error.as_deref().is_some_and(|e| e.starts_with("Take control")));
        app.take_bot_control();
        assert!(app.bot_observing(), "control comes only from the server's owner change");

        app.bots_on_control_change("proc_bot", true);
        assert!(app.bot_controlling() && !app.bot_observing());
        app.interrupt_bot();
        assert_eq!(app.bots.selected().unwrap().activity, "idle", "the controller stops");
    }

    #[test]
    fn a_subscription_reply_alone_sets_control() {
        let mut app = live_bot();
        app.bot_subscribed("proc_bot", true, Some(&serde_json::json!({ "controlling": true })));
        assert!(app.bot_controlling());
        let mut app = live_bot();
        app.bot_subscribed("proc_bot", false, None);
        assert!(
            !app.bot_controlling() && app.bot_observing(),
            "a failed subscription still offers Take control"
        );
        app.bots_on_control_change("proc_bot", true);
        assert!(app.bot_controlling(), "and taking it works");
        let mut app = live_bot();
        app.bot_subscribed("proc_bot", true, Some(&serde_json::json!({})));
        assert!(!app.bot_controlling(), "a reply that doesn't say is not control");
    }

    #[test]
    fn nothing_is_written_before_control_is_confirmed() {
        let mut app = live_bot();
        app.bots.control.apply_snapshot(requests_snapshot());
        let question = app.bots.control.questions()[0].clone();
        app.bots
            .control
            .requests
            .choose_question_option(&answer_key("q1", "k"), "A", false);
        // Clicks queued while the subscription is out reach a client without control.
        app.reply_bot_permission("perm", PermissionChoice::Once);
        app.send_bot_question(&question);
        let form = app.bots.control.choice_forms()[0].1.clone();
        app.send_bot_question(&form);
        app.decline_bot_form("form1");
        let control = &app.bots.control;
        assert!(control.replies.is_empty() && control.requests.responding.is_empty());
        assert!(control.permission().is_some() && control.questions().len() == 1);
        assert_eq!(control.choice_forms().len(), 1);
        app.bots.composer = TextEdit::new("hello");
        app.send_bot_message();
        assert_eq!(app.bots.composer.text, "hello");
        app.restart_bot(false);
        assert!(!app.bots.busy);

        // Confirmed, then the socket drops and comes back: control is gone until confirmed
        // again, and a reply that was in flight is forgotten rather than resent.
        app.bots_on_control_change("proc_bot", true);
        assert!(app.bot_controlling());
        app.bots.control.requests.responding.insert("perm".into());
        app.bots.control.replies.insert("lost".into(), "perm".into());
        app.conn = ConnState::Disconnected;
        assert!(!app.bot_controlling());
        app.conn = ConnState::Live;
        app.bots_on_connected();
        assert!(!app.bot_controlling() && app.bot_observing());
        assert!(app.bots.control.replies.is_empty());
        assert!(!app.bots.control.is_responding("perm"), "the card can be answered again");
        app.bot_interaction_reply("lost", true, None);
        assert!(app.bots.control.permission().is_some(), "a stale ack changes nothing");
        app.reply_bot_permission("perm", PermissionChoice::Once);
        assert!(app.bots.control.replies.is_empty(), "still no write before confirmation");

        // Offline demo keeps working without a server.
        let mut demo = AppState::demo();
        demo.bots.control.apply_snapshot(requests_snapshot());
        assert!(demo.bot_controlling() && !demo.bot_observing());
        demo.reply_bot_permission("perm", PermissionChoice::Once);
        assert!(demo.bots.control.permission().is_none());
    }

    #[test]
    fn snapshots_show_one_approval_and_only_choice_forms() {
        let mut app = live_bot();
        let conv = serde_json::json!({
            "processId": "proc_bot", "epoch": "e", "harness": "codex",
            "snapshot": serde_json::to_value(requests_snapshot()).unwrap(),
        });
        app.bot_snapshot_reply("proc_other", true, Some(conv.clone()));
        assert!(app.bots.control.requests.snapshot.is_none(), "another process's snapshot");
        app.bot_snapshot_reply("proc_bot", true, Some(conv));
        let control = app.bot_requests().unwrap();
        assert_eq!(control.permission().map(|p| p.id.as_str()), Some("perm"));
        assert_eq!(control.questions().len(), 1);
        let forms = control.choice_forms();
        assert_eq!(forms.len(), 1, "a typed field keeps a form out of the chat");
        assert_eq!(forms[0].1.questions.len(), 1, "Shade waits for Red");
        assert_eq!(
            build_form_answer(&control.requests, forms[0].0).unwrap(),
            serde_json::json!({ "colour": "blue" }).as_object().unwrap().clone(),
            "the default is chosen"
        );

        let key = answer_key("form1", "colour");
        app.bots.control.requests.choose_question_option(&key, "Red", false);
        let control = &app.bots.control;
        let forms = control.choice_forms();
        let (form, request) = &forms[0];
        assert_eq!(request.questions.len(), 2);
        assert_eq!(
            build_form_answer(&control.requests, form).unwrap_err(),
            "Answer \"Shade\" before submitting."
        );
    }

    #[test]
    fn replies_go_once_and_a_refusal_keeps_the_card() {
        let mut app = live_bot();
        app.bots.control.apply_snapshot(requests_snapshot());
        app.bots_on_control_change("proc_bot", true);
        app.bots.control.requests.responding.insert("perm".into());
        app.bots.control.replies.insert("t1".into(), "perm".into());
        app.reply_bot_permission("perm", PermissionChoice::Reject);
        assert_eq!(app.bots.control.replies.len(), 1, "a reply in flight isn't sent twice");

        app.bot_interaction_reply("t1", false, Some("Refused".into()));
        assert_eq!(app.bots.error.as_deref(), Some("Refused"));
        assert!(app.bots.control.permission().is_some(), "the card stays to try again");
        assert!(!app.bots.control.is_responding("perm"));
        app.bot_interaction_reply("t1", true, None);
        assert!(app.bots.control.permission().is_some(), "a reply is handled once");

        app.bots.control.requests.reject_notes.insert("perm".into(), TextEdit::new("no"));
        app.bots.control.replies.insert("t2".into(), "perm".into());
        app.bot_interaction_reply("t2", true, None);
        assert!(app.bots.control.permission().is_none());
        assert!(app.bots.control.requests.reject_notes.is_empty());
    }

    #[test]
    fn demo_answers_validate_then_clear_their_cards() {
        let mut app = AppState::demo();
        app.bots.control.apply_snapshot(requests_snapshot());
        let request = app.bots.control.questions()[0].clone();
        app.send_bot_question(&request);
        assert!(app.bots.control.requests.question_attempted.contains("q1"));
        assert_eq!(app.bots.control.questions().len(), 1, "unanswered stays");
        app.bots
            .control
            .requests
            .choose_question_option(&answer_key("q1", "k"), "B", false);
        app.send_bot_question(&request);
        assert!(app.bots.control.questions().is_empty());

        app.reply_bot_permission("perm", PermissionChoice::Once);
        assert!(app.bots.control.permission().is_none());
        let (_, form) = app.bots.control.choice_forms().pop().map(|(f, q)| (f.clone(), q)).unwrap();
        app.send_bot_question(&form);
        assert!(app.bots.control.choice_forms().is_empty(), "the form submits as a form");
    }
}
