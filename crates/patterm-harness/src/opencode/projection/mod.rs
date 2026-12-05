//! OpenCode's transcript, as `OpenCodeServerService.ts` and
//! `OpenCodeProjection.ts` serve it.
//!
//! OpenCode stores every row, so a snapshot's rows are a native read: the
//! newest window, the newest rows of the subagents its tools started, and
//! text still streaming that the read cannot hold yet. Between snapshots,
//! stream events update only the row they name. The [`Transcript`] here
//! carries those events and the revision; its window holds the rows events
//! touched, not the snapshot's.
//!
//! `session.instructions.*` events carry Patterm's context and memory. They
//! are never rows and are never logged.

mod parts;
mod rows;
mod views;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};
use uuid::Uuid;

use super::activity::{Execution, execution_event};
use super::{
    NativeEvent, OpenCodeError, OpenCodeEvent, OpenCodeSession, OpenCodeSnapshot, PendingRequest,
    Subagent, TaskOutput as NativeOutput,
};
use crate::goals::GoalLog;
use crate::projection::{
    Change, Controls, ImageStore, Limits, Message, MessageKind, NoticeLevel, OlderPage, Role,
    Snapshot, Transcript, iso, now_iso,
};
use crate::task_output::{self, TaskOutput};
use crate::{Event, lock};
use parts::{Parts, Update};

const LIMITS: Limits = Limits {
    main: 200,
    nested: 320,
};
// How many stored messages a seed reads part indices from.
const SEED_MESSAGES: usize = 20;
// Subagent sessions whose parts are tracked; the oldest go first.
const CHILDREN: usize = 5_000;
const DISCONNECTED: &str =
    "Could not reconnect to the OpenCode event stream; check the shared server.";

pub struct OpenCodeProjection {
    transcript: Transcript,
    images: Option<Arc<Mutex<ImageStore>>>,
    session_id: String,
    parts: Parts,
    // Subagent session -> the tool row that started it, and its parts.
    children: Vec<Child>,
    goals: GoalLog,
    controls: Controls,
    last_turn_boundary_at: Option<String>,
}

struct Child {
    session_id: String,
    row_id: String,
    parts: Parts,
    seeded: bool,
}

impl OpenCodeProjection {
    /// `images` is the directory transcript images are stored in.
    pub fn new(session_id: impl Into<String>, images: Option<PathBuf>) -> Self {
        Self {
            transcript: Transcript::new(LIMITS),
            images: images.map(|directory| Arc::new(Mutex::new(ImageStore::new(directory)))),
            session_id: session_id.into(),
            parts: Parts::default(),
            children: Vec::new(),
            goals: GoalLog::default(),
            controls: Controls::default(),
            last_turn_boundary_at: None,
        }
    }

    pub fn transcript(&mut self) -> &mut Transcript {
        &mut self.transcript
    }

    /// Records where each stored part sits, so events for them update the
    /// rows a snapshot shows. Call with the first snapshot after subscribing
    /// and after each reconnect.
    pub fn seed(&mut self, native: &OpenCodeSnapshot) {
        self.parts
            .seed(native.rows.iter().rev().take(SEED_MESSAGES));
    }

    /// Reads the stored parts of subagents first seen since the last call,
    /// so their events land on the rows a snapshot shows.
    pub async fn seed_subagents(&mut self, session: &OpenCodeSession) {
        for child in self.children.iter_mut().filter(|child| !child.seeded) {
            child.seeded = true;
            // Best effort: events still make rows.
            if let Ok(NativeOutput::Messages { rows, .. }) =
                session.task_output(&child.session_id, None).await
            {
                child.parts.seed(rows.iter().rev().take(SEED_MESSAGES));
            }
        }
    }

    /// Applies one driver event; afterwards the host sends
    /// `transcript().take_events()`.
    pub fn apply(&mut self, event: &Event<OpenCodeEvent>) {
        match &event.event {
            OpenCodeEvent::Native(native) if native.session_id == self.session_id => {
                self.own(native)
            }
            OpenCodeEvent::Native(native) => self.nested(native),
            OpenCodeEvent::Status(status) => {
                let (status, detail) = views::status(Some(status));
                self.transcript.publish(Change::Status { status, detail });
            }
            OpenCodeEvent::TurnBoundary => {
                self.last_turn_boundary_at = Some(now_iso());
                self.transcript.publish(Change::TurnBoundary);
            }
            OpenCodeEvent::Subagent(subagent) => self.subagent(subagent),
            // Only a snapshot carries the goal and its markers.
            OpenCodeEvent::Goal(goal) => {
                self.goals.observe(goal.as_ref().map(views::goal), false);
                self.transcript.publish(Change::Pending);
            }
            OpenCodeEvent::Stale => self.transcript.publish(Change::Pending),
            OpenCodeEvent::Reconnecting => self.transcript.publish(Change::Reconnecting),
            OpenCodeEvent::Disconnected => self.transcript.publish(Change::Error {
                detail: DISCONNECTED.into(),
            }),
            // The host saves the tracked prompts.
            OpenCodeEvent::Tracked => {}
        }
    }

    /// The controls a snapshot carries, read natively. Call before
    /// [`snapshot`](Self::snapshot) when `controls_revision` changed.
    pub async fn refresh(&mut self, session: &OpenCodeSession) -> Result<(), OpenCodeError> {
        self.controls = views::controls(&session.controls().await?);
        Ok(())
    }

    /// The snapshot from a native read. Apply the events up to its revision
    /// first: the rows here then hold the text they streamed.
    pub fn snapshot(&mut self, native: &OpenCodeSnapshot) -> Snapshot {
        self.transcript.flush_appends();
        for nested in &native.subagents {
            let row = tool_row(&native.rows, &nested.subagent).or_else(|| {
                self.child(&nested.subagent.session_id)
                    .map(|child| child.row_id.clone())
            });
            if let Some(row) = row {
                self.set_child(&nested.subagent.session_id, row);
            }
        }
        let mut live = HashMap::new();
        self.parts.live(&mut live);
        for child in &self.children {
            child.parts.live(&mut live);
        }
        let mut native_rows = native.rows.clone();
        for nested in &native.subagents {
            let Some(parent) = self
                .child(&nested.subagent.session_id)
                .map(|child| child.row_id.clone())
            else {
                continue;
            };
            native_rows.extend(nested.rows.iter().map(|row| {
                let mut row = row.clone();
                if let Some(object) = row.as_object_mut() {
                    object.insert("parentId".into(), parent.clone().into());
                }
                row
            }));
        }
        let rows = self.stored(rows::with_live_parts(native_rows, &live));
        // A read is what the plugin holds; a change it shows that the events
        // did not is still a change.
        let goal = native.goal.as_ref().map(views::goal);
        let quiet = !self.goals.known();
        self.goals.observe(goal.clone(), quiet);
        let (status, status_detail) = views::status(native.status.as_ref());
        Snapshot {
            revision: self.transcript.revision(),
            status,
            status_detail,
            messages: self.goals.place(rows::project(&rows)),
            history_cursor: native.cursor.clone(),
            permissions: native
                .permissions
                .iter()
                .filter_map(|request| views::permission(&subagent_request(request, false)))
                .collect(),
            questions: Vec::new(),
            forms: native
                .forms
                .iter()
                .filter_map(|request| views::form(&subagent_request(request, true)))
                .collect(),
            usage: views::usage(&native.usage),
            tasks: native.tasks.iter().map(views::task).collect(),
            queue: native.queue.iter().map(views::queued).collect(),
            goal,
            controls: self.controls.clone(),
            last_turn_boundary_at: self.last_turn_boundary_at.clone(),
            mcp_failures: Vec::new(),
            history_unavailable: None,
        }
    }

    /// The page before `cursor`, read from the native session.
    pub async fn older(
        &self,
        session: &OpenCodeSession,
        cursor: &str,
    ) -> Result<OlderPage, OpenCodeError> {
        let page = session.older_rows(cursor).await?;
        Ok(OlderPage {
            messages: rows::project(&self.stored(page.rows)),
            cursor: page.cursor,
            archived_messages: Vec::new(),
        })
    }

    /// A subagent's own rows, or the end of a background shell's output.
    pub async fn task_output(
        &self,
        session: &OpenCodeSession,
        task_id: &str,
        since: Option<&str>,
        cursor: Option<&str>,
    ) -> Result<TaskOutput, OpenCodeError> {
        Ok(match session.task_output(task_id, cursor).await? {
            NativeOutput::Messages { rows, cursor } => {
                task_output::messages(rows::project(&self.stored(rows)), cursor, since)
            }
            NativeOutput::Text { text, truncated } => task_output::text(text, truncated, since),
            NativeOutput::Missing => task_output::missing(),
        })
    }

    // This session's own events. Ids match a native read's rows.
    fn own(&mut self, event: &NativeEvent) {
        let (kind, data) = (event.kind.as_str(), &event.data);
        let at = iso(event.at);
        if let Some(execution) = execution_event(kind, data) {
            let failure = present(data.get("error").and_then(|error| error.get("message")))
                .or_else(|| present(data.get("message")))
                .map(js_string)
                .unwrap_or_default();
            let failure = failure.trim();
            if execution == Execution::Failed && !failure.is_empty() {
                let id = event
                    .id
                    .clone()
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                let notice = Message {
                    created_at: Some(at.clone()),
                    completed_at: Some(at),
                    ..Message::notice(format!("error_{id}"), NoticeLevel::Error, failure)
                };
                self.replace(notice);
            }
            return;
        }
        match kind {
            "session.retry.scheduled" => {
                let Some(message) = data.get("assistantMessageID").and_then(Value::as_str) else {
                    return;
                };
                let error = present(data.get("error").and_then(|error| error.get("message")))
                    .map_or_else(|| "Request failed".to_owned(), js_string);
                let attempt =
                    present(data.get("attempt")).map_or_else(|| "?".to_owned(), js_string);
                let notice = Message {
                    created_at: Some(at),
                    ..Message::notice(
                        format!("{message}-retry"),
                        NoticeLevel::Warning,
                        format!("{error}; retrying (attempt {attempt})"),
                    )
                };
                self.replace(notice);
            }
            "session.compaction.started"
            | "session.compaction.ended"
            | "session.compaction.failed" => {
                let failed = kind.ends_with(".failed");
                let text = if kind.ends_with(".started") {
                    "Compacting the conversation…".to_owned()
                } else if failed {
                    let reason = present(data.get("error").and_then(|error| error.get("message")))
                        .map_or_else(|| "unknown error".to_owned(), js_string);
                    format!("Compaction failed: {reason}")
                } else {
                    "Conversation compacted".to_owned()
                };
                let level = if failed {
                    NoticeLevel::Error
                } else {
                    NoticeLevel::Info
                };
                let notice = Message {
                    created_at: Some(at.clone()),
                    completed_at: (!kind.ends_with(".started")).then_some(at),
                    ..Message::notice(format!("compaction_{}", self.session_id), level, text)
                };
                self.replace(notice);
            }
            "message.part.updated" => {
                let update = self.parts.legacy_part(data, &at);
                self.publish(update, None);
            }
            "message.part.delta" => {
                let update = self.parts.legacy_delta(data);
                self.publish(update, None);
            }
            _ => {
                let update = content(&mut self.parts, kind, data, &at, self.images.as_deref());
                self.publish(update, None);
            }
        }
    }

    // A direct subagent's content, nested under the tool row that started
    // it. Appends carry the parent too: a snapshot taken mid-run may not
    // hold the row yet, and it must not appear as the agent's own prose.
    fn nested(&mut self, event: &NativeEvent) {
        let at = iso(event.at);
        let Some(index) = self
            .children
            .iter()
            .position(|child| child.session_id == event.session_id)
        else {
            return;
        };
        let child = &mut self.children[index];
        let parent = child.row_id.clone();
        let update = content(
            &mut child.parts,
            &event.kind,
            &event.data,
            &at,
            self.images.as_deref(),
        );
        self.publish(update, Some(parent));
    }

    fn subagent(&mut self, subagent: &Subagent) {
        if self.child(&subagent.session_id).is_some() {
            return;
        }
        if let Some(row) = self
            .parts
            .tool_row(&subagent.tool_call_id)
            .map(str::to_owned)
        {
            self.set_child(&subagent.session_id, row);
        }
    }

    fn publish(&mut self, update: Update, parent: Option<String>) {
        match update {
            Update::Replace(mut message) => {
                message.parent_id = parent;
                self.replace(*message);
            }
            Update::Append { id, delta, kind } => {
                self.transcript
                    .patch(&id, false, |row| row.text.push_str(&delta));
                self.transcript.publish(Change::Append {
                    id,
                    delta,
                    message_kind: Some(kind),
                    parent_id: parent,
                });
            }
            Update::Unplaced => self.transcript.publish(Change::Pending),
            Update::None => {}
        }
    }

    // Sent as built: each event carries its own times, as the stream gave
    // them, and the window takes the row whole.
    fn replace(&mut self, message: Message) {
        if self.transcript.get(&message.id).is_some() {
            let row = message.clone();
            self.transcript
                .patch(&message.id, false, move |held| *held = row);
        } else {
            self.transcript.upsert(message.clone(), false, false);
        }
        self.transcript.publish(Change::Replace {
            message: Box::new(message),
        });
    }

    fn stored(&self, rows: Vec<Value>) -> Vec<Value> {
        let mut images = self.images.as_ref().map(|images| lock(images));
        rows::with_stored_images(rows, images.as_deref_mut())
    }

    fn child(&self, session_id: &str) -> Option<&Child> {
        self.children
            .iter()
            .find(|child| child.session_id == session_id)
    }

    fn set_child(&mut self, session_id: &str, row_id: String) {
        if let Some(child) = self
            .children
            .iter_mut()
            .find(|child| child.session_id == session_id)
        {
            child.row_id = row_id;
            return;
        }
        if self.children.len() >= CHILDREN {
            self.children.remove(0);
        }
        self.children.push(Child {
            session_id: session_id.to_owned(),
            row_id,
            parts: Parts::default(),
            seeded: false,
        });
    }
}

// Text, reasoning, tool and admitted-prompt events, the same for the agent
// and its subagents. Everything else changes no row.
fn content(
    parts: &mut Parts,
    kind: &str,
    data: &Map<String, Value>,
    at: &str,
    images: Option<&Mutex<ImageStore>>,
) -> Update {
    if kind.starts_with("session.text.") || kind.starts_with("session.reasoning.") {
        return parts.family(kind, data, at);
    }
    if kind.starts_with("session.tool.") {
        let mut images = images.map(lock);
        return parts.tool(kind, data, at, images.as_deref_mut());
    }
    // The admitted row keeps its inbox id, the id a read gives the prompt,
    // so a reconnect never shows it twice. Synthetic items, such as a
    // finished subagent's result, are not the user's.
    if kind == "session.inbox.enqueued" {
        let item = data.get("item").unwrap_or(&Value::Null);
        let id = data
            .get("inboxID")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let (false, true, Some(text)) = (
            id.is_empty(),
            item["type"] == "user",
            item["payload"]["text"].as_str(),
        ) {
            return Update::Replace(Box::new(Message {
                client_message_id: rows::client_message_id(id),
                created_at: Some(at.to_owned()),
                completed_at: Some(at.to_owned()),
                ..Message::new(id, Role::User, MessageKind::Text, text)
            }));
        }
    }
    Update::None
}

// A subagent's request says so: a permission in its action, a form in its
// detail.
fn subagent_request(request: &PendingRequest, form: bool) -> Value {
    let mut row = request.request.clone();
    if let (true, Some(object)) = (request.subagent, row.as_object_mut()) {
        if form {
            object.insert("detail".into(), "Requested by a subagent".into());
        } else {
            let action =
                present(object.get("action")).map_or_else(|| "Request".to_owned(), js_string);
            object.insert("action".into(), format!("Subagent: {action}").into());
        }
    }
    row
}

// The row of the tool call that started a subagent, from the read's rows.
fn tool_row(rows: &[Value], subagent: &Subagent) -> Option<String> {
    let message = rows
        .iter()
        .find(|row| row["id"] == subagent.message_id.as_str())?;
    let index = message["content"]
        .as_array()?
        .iter()
        .position(|part| part["type"] == "tool" && part["id"] == subagent.tool_call_id.as_str())?;
    Some(format!("{}-{index}", subagent.message_id))
}

fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}
