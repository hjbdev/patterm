//! Turning driver events into the transcript the client renders.
//!
//! Each harness has its own projection (`claude::projection` and so on). They
//! share [`Transcript`]: the live message window, the session revision and
//! the events that keep a subscriber's copy of the window current. A
//! harness host owns one per session, applies driver events to it, and sends
//! what [`Transcript::take_events`] returns to its subscribers.

mod images;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use images::ImageStore;
pub use patterm_protocol::conversation::*;

/// How long streamed text may wait to be merged with more before it's sent.
/// The host flushes then; any other event, snapshot or subscription sends it
/// first, so subscribers see one order.
pub const APPEND_FLUSH: Duration = Duration::from_millis(50);

#[derive(Debug)]
struct PendingAppend {
    id: String,
    delta: String,
    message_kind: Option<MessageKind>,
    parent_id: Option<String>,
}

/// The live window and its revisioned events.
#[derive(Debug)]
pub struct Transcript {
    messages: Vec<Message>,
    revision: u64,
    appends: Vec<PendingAppend>,
    events: Vec<Event>,
    limits: Limits,
}

/// How many rows the window keeps. Subagents can stream hundreds of rows, so
/// nested rows have their own budget and can't evict the main thread.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub main: usize,
    pub nested: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            main: 400,
            nested: 400,
        }
    }
}

impl Transcript {
    pub fn new(limits: Limits) -> Self {
        Self {
            messages: Vec::new(),
            revision: 0,
            appends: Vec::new(),
            events: Vec::new(),
            limits,
        }
    }

    /// The window, oldest first. Streamed text is already in it, sent or not.
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// The last revision sent. Streamed text not yet sent is already in the
    /// window, so a snapshot flushes it first and then reads this.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn get(&self, id: &str) -> Option<&Message> {
        self.messages.iter().find(|message| message.id == id)
    }

    /// Adds a row or replaces it whole. The first sight of a row stamps
    /// `created_at` and `complete` stamps `completed_at`, unless the harness
    /// gave either; neither changes afterwards.
    pub fn upsert(&mut self, mut message: Message, notify: bool, complete: bool) {
        let index = self.index(&message.id);
        let existing = index.map(|index| &self.messages[index]);
        let now = now_iso();
        message.created_at = existing
            .and_then(|row| row.created_at.clone())
            .or(message.created_at)
            .or_else(|| Some(now.clone()));
        message.completed_at = existing
            .and_then(|row| row.completed_at.clone())
            .or(message.completed_at)
            .or_else(|| complete.then_some(now));
        match index {
            Some(index) => self.messages[index] = message.clone(),
            None => self.messages.push(message.clone()),
        }
        self.trim(None);
        if notify {
            self.publish(Change::Replace {
                message: Box::new(message),
            });
        }
    }

    /// Changes a row in place; a missing row is left alone.
    pub fn patch(&mut self, id: &str, notify: bool, change: impl FnOnce(&mut Message)) {
        let Some(index) = self.index(id) else {
            return;
        };
        change(&mut self.messages[index]);
        if notify {
            let message = self.messages[index].clone();
            self.publish(Change::Replace {
                message: Box::new(message),
            });
        }
    }

    /// Adds a row straight after `anchor`, or first when `anchor` is `None`
    /// or gone, and stamps `created_at` unless the harness gave it. Trimming
    /// keeps the new row. Subscribers only see rows appended, so the caller
    /// publishes the refresh that shows it.
    pub fn insert_after(&mut self, anchor: Option<&str>, mut message: Message) {
        if message.created_at.is_none() {
            message.created_at = Some(now_iso());
        }
        let at = anchor
            .and_then(|anchor| self.index(anchor))
            .map_or(0, |index| index + 1);
        let id = message.id.clone();
        self.messages.insert(at, message);
        self.trim(Some(&id));
    }

    pub fn remove(&mut self, id: &str) -> Option<Message> {
        let index = self.index(id)?;
        Some(self.messages.remove(index))
    }

    /// Streams text onto a row: it joins the row now and reaches subscribers
    /// merged with the rest of the burst.
    pub fn append(&mut self, id: &str, delta: &str) {
        let Some(index) = self.index(id) else {
            return;
        };
        self.messages[index].text.push_str(delta);
        self.push_append(id.to_owned(), delta.to_owned(), None, None);
    }

    /// Streams text onto an OpenCode part, preserving its kind and parent even
    /// when the row itself is outside the in-memory message window.
    pub fn append_part(
        &mut self,
        id: String,
        delta: String,
        message_kind: Option<MessageKind>,
        parent_id: Option<String>,
    ) {
        if delta.is_empty() {
            return;
        }
        if let Some(index) = self.index(&id) {
            self.messages[index].text.push_str(&delta);
        }
        self.push_append(id, delta, message_kind, parent_id);
    }

    fn push_append(
        &mut self,
        id: String,
        delta: String,
        message_kind: Option<MessageKind>,
        parent_id: Option<String>,
    ) {
        match self.appends.last_mut() {
            Some(last)
                if last.id == id
                    && last.message_kind == message_kind
                    && last.parent_id == parent_id =>
            {
                last.delta.push_str(&delta);
            }
            _ => self.appends.push(PendingAppend {
                id,
                delta,
                message_kind,
                parent_id,
            }),
        }
    }

    /// Whether streamed text waits to be sent; the host flushes it after
    /// [`APPEND_FLUSH`].
    pub fn has_appends(&self) -> bool {
        !self.appends.is_empty()
    }

    pub fn flush_appends(&mut self) {
        for pending in std::mem::take(&mut self.appends) {
            self.send(Change::Append {
                id: pending.id,
                delta: pending.delta,
                message_kind: pending.message_kind,
                parent_id: pending.parent_id,
            });
        }
    }

    /// Sends a change after any streamed text before it.
    pub fn publish(&mut self, change: Change) {
        self.flush_appends();
        self.send(change);
    }

    /// The events since the last call, in revision order.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// Drops the oldest rows past the limits. Rows nested under a dropped
    /// tool row go with it, or they would render in the main thread.
    /// `preserve` is never dropped, such as the row a turn is writing.
    pub fn trim(&mut self, preserve: Option<&str>) {
        let Limits { main, nested } = self.limits;
        let nested_rows = self
            .messages
            .iter()
            .filter(|row| row.parent_id.is_some())
            .count();
        let main_rows = self.messages.len() - nested_rows;
        if main_rows <= main && nested_rows <= nested {
            return;
        }
        let mut drop_main = main_rows.saturating_sub(main);
        let mut drop_nested = nested_rows.saturating_sub(nested);
        let mut dropped = std::collections::HashSet::new();
        self.messages.retain(|row| {
            if preserve == Some(row.id.as_str()) {
                return true;
            }
            let drop = match &row.parent_id {
                Some(parent) => {
                    let over = drop_nested > 0;
                    drop_nested = drop_nested.saturating_sub(1);
                    over || dropped.contains(parent)
                }
                None => {
                    let over = drop_main > 0;
                    drop_main = drop_main.saturating_sub(1);
                    over
                }
            };
            if drop {
                dropped.insert(row.id.clone());
            }
            !drop
        });
    }

    fn index(&self, id: &str) -> Option<usize> {
        self.messages.iter().position(|message| message.id == id)
    }

    fn send(&mut self, change: Change) {
        self.revision += 1;
        self.events.push(Event {
            revision: self.revision,
            change,
        });
    }
}

/// Now as JavaScript's `toISOString` writes it, as rows carry times.
pub fn now_iso() -> String {
    iso(SystemTime::now())
}

/// `time` as `2026-12-03T21:33:19.019Z`.
pub fn iso(time: SystemTime) -> String {
    let millis = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    let millis = i64::try_from(millis).unwrap_or(i64::MAX);
    let (days, rest) = (millis.div_euclid(86_400_000), millis.rem_euclid(86_400_000));
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000
    )
}

/// Milliseconds since the epoch as an ISO time, for harnesses that report
/// them. Times at or before the epoch are unusable, not 1970.
pub fn iso_millis(millis: f64) -> Option<String> {
    (millis.is_finite() && millis > 0.0).then(|| {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked positive and finite; whole milliseconds"
        )]
        let millis = millis as u64;
        iso(UNIX_EPOCH + Duration::from_millis(millis))
    })
}

// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}
