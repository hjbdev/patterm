//! Codex's transcript: thread items and their deltas as rows, subagent rows
//! nested under the item that spawned them, and the requests, tasks, usage,
//! goal and controls a snapshot carries.

mod items;
mod views;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use super::{CodexDriver, CodexError, CodexEvent, CodexSnapshot, CollaborationMode, RequestKind};
use crate::goals::GoalLog;
use crate::projection::{
    Change, Controls, DeliveryStatus, ImageStore, Limits, Message, MessageKind, OlderPage, Role,
    Snapshot, Transcript, now_iso,
};
use crate::task_output::TaskOutput;
use crate::{BoundedSet, Event, lock};

const LIMITS: Limits = Limits {
    main: 200,
    nested: 320,
};
const OLDER_PAGE: u32 = 50;
const CHILD_THREADS: usize = 8;
const CHILD_ITEMS: u32 = 40;
// The app-server caps a page at 100.
const TASK_ITEMS: u32 = 100;
const BACKGROUND: usize = 500;

pub struct CodexProjection {
    transcript: Transcript,
    images: Option<Arc<Mutex<ImageStore>>>,
    thread_id: String,
    // Subagent thread -> the row that spawned it, oldest first.
    children: Vec<(String, String)>,
    // Subagent rows already created, so a delta before item/started nests.
    child_rows: BoundedSet,
    // Tool output placeholders, whose text a seed read already holds.
    placeholders: HashSet<String>,
    // Commands that outlived their tool call as background terminals, with
    // the process that stops them. Codex lists only running ones, so each is
    // remembered to keep its task after it exits.
    background: Vec<(String, String)>,
    goals: GoalLog,
    answered_plan: Option<String>,
    // Native cursor for items before the window. Trimming makes it skip
    // rows, so the next refresh reads a fresh one.
    cursor: Option<String>,
    cursor_stale: bool,
    history_unavailable: bool,
    // Native rows a refreshed cursor follows that the window had lost, shown
    // ahead of it so cursor and window meet.
    gap: Vec<Message>,
    // Events up to this driver revision arrived while the seed read was in
    // flight, so the read may already hold their text.
    seeded_through: u64,
    seed_deltas: Vec<(String, String)>,
    controls: Controls,
    config_tier: Option<Option<String>>,
    last_turn_boundary_at: Option<String>,
}

impl CodexProjection {
    /// `images` is the directory transcript images are stored in.
    pub fn new(thread_id: impl Into<String>, images: Option<PathBuf>) -> Self {
        Self {
            transcript: Transcript::new(LIMITS),
            images: images.map(|directory| Arc::new(Mutex::new(ImageStore::new(directory)))),
            thread_id: thread_id.into(),
            children: Vec::new(),
            child_rows: BoundedSet::default(),
            placeholders: HashSet::new(),
            background: Vec::new(),
            goals: GoalLog::default(),
            answered_plan: None,
            cursor: None,
            cursor_stale: false,
            history_unavailable: false,
            gap: Vec::new(),
            seeded_through: 0,
            seed_deltas: Vec::new(),
            controls: Controls::default(),
            config_tier: None,
            last_turn_boundary_at: None,
        }
    }

    pub fn transcript(&mut self) -> &mut Transcript {
        &mut self.transcript
    }

    /// The plan whose approval card was answered, so it does not return.
    pub fn set_answered_plan(&mut self, plan: Option<String>) {
        self.answered_plan = plan;
        self.transcript.publish(Change::Pending);
    }

    /// The Codex process behind a background terminal task, which stops it.
    pub fn terminal(&self, task_id: &str) -> Option<&str> {
        self.background
            .iter()
            .find(|(item, _)| item == task_id)
            .map(|(_, process)| process.as_str())
    }

    /// Reads the window natively: the agent's newest items and the newest
    /// items of the subagents they spawned. Apply the driver events that
    /// arrived meanwhile afterwards; they are reconciled with the read.
    pub async fn seed(&mut self, driver: &CodexDriver) -> Result<(), CodexError> {
        let page = driver
            .items(&self.thread_id, LIMITS.main as u32, None)
            .await?;
        let rows: Vec<Message> = page
            .items
            .iter()
            .filter_map(|entry| self.entry(entry))
            .collect();
        for (thread, item) in spawned(&rows) {
            self.set_child(thread, item);
        }
        let skip = self.children.len().saturating_sub(CHILD_THREADS);
        let mut nested = Vec::new();
        for (thread, parent) in &self.children[skip..] {
            let Ok(child) = driver.items(thread, CHILD_ITEMS, None).await else {
                continue;
            };
            nested.extend(child.items.iter().filter_map(|entry| {
                let mut row = self.entry(entry)?;
                row.parent_id = Some(parent.clone());
                Some(row)
            }));
        }
        for row in rows.into_iter().chain(nested) {
            self.transcript.upsert(row, false, false);
        }
        self.cursor = page.cursor;
        self.cursor_stale = false;
        self.history_unavailable = page.unavailable;
        self.seeded_through = driver.snapshot().revision;
        Ok(())
    }

    /// Applies one driver event; afterwards the host sends
    /// `transcript().take_events()`.
    pub fn apply(&mut self, event: &Event<CodexEvent>, driver: &CodexSnapshot) {
        let merging = event.revision <= self.seeded_through;
        if !merging {
            self.finish_seed();
        }
        let pending = match &event.event {
            CodexEvent::Notification { method, params } => {
                self.notification(method, params, driver, merging)
            }
            CodexEvent::Status { status, detail } => {
                self.transcript.publish(Change::Status {
                    status: views::delivery(*status),
                    detail: detail.clone(),
                });
                false
            }
            CodexEvent::TurnBoundary => {
                self.last_turn_boundary_at = Some(now_iso());
                self.transcript.publish(Change::TurnBoundary);
                false
            }
            CodexEvent::Opened(_) | CodexEvent::Closed { .. } | CodexEvent::Subagents => true,
            // The read at start, not a change anyone saw; changes arrive as
            // notifications first.
            CodexEvent::Goal(goal) if !self.goals.known() => {
                self.goals.observe(goal.as_ref().map(views::goal), true);
                goal.is_some()
            }
            CodexEvent::Exited { message } => {
                self.transcript.publish(Change::Error {
                    detail: message.clone(),
                });
                false
            }
            CodexEvent::Goal(_)
            | CodexEvent::Usage
            | CodexEvent::McpFailed { .. }
            | CodexEvent::MemoryStale => false,
        };
        // Only a snapshot carries requests, tasks and the goal.
        if pending {
            self.transcript.publish(Change::Pending);
        }
    }

    /// Native reads a snapshot needs: a fresh cursor after trimming, the
    /// background terminals and the controls. Call before
    /// [`snapshot`](Self::snapshot) when a reader wants one.
    pub async fn refresh(&mut self, driver: &CodexDriver) {
        if self.cursor_stale
            && !self.history_unavailable
            && let Ok(page) = driver
                .items(&self.thread_id, LIMITS.main as u32, None)
                .await
        {
            let listing: Vec<Message> = page
                .items
                .iter()
                .filter_map(|entry| self.entry(entry))
                .collect();
            let present: HashSet<&str> = self
                .transcript
                .messages()
                .iter()
                .map(|row| row.id.as_str())
                .collect();
            let shared = listing
                .iter()
                .position(|row| present.contains(row.id.as_str()))
                .unwrap_or(listing.len());
            self.gap = listing[..shared].to_vec();
            self.cursor = page.cursor;
            self.cursor_stale = false;
        }
        let terminals = driver.background_terminals().await;
        let snapshot = driver.snapshot();
        self.track_background(terminals, snapshot.active_turn.is_some());
        if self.config_tier.is_none() {
            self.config_tier = Some(driver.config_tier().await);
        }
        if let Ok(models) = driver.models().await {
            let tier = self.config_tier.clone().flatten();
            self.controls = views::controls(&models, &snapshot.settings, tier.as_deref());
        }
    }

    /// Flushes pending appends, then the whole snapshot.
    pub fn snapshot(&mut self, driver: &CodexSnapshot) -> Snapshot {
        self.finish_seed();
        // The read at start found none: known, and not a change.
        if !self.goals.known()
            && let Some(goal) = &driver.goal
        {
            self.goals.observe(goal.as_ref().map(views::goal), true);
        }
        self.transcript.flush_appends();
        let rows: Vec<Message> = self
            .gap
            .iter()
            .chain(self.transcript.messages())
            .cloned()
            .collect();
        let (status, status_detail) = views::shown(driver);
        let idle = driver.pending.is_empty()
            && matches!(status, DeliveryStatus::Idle | DeliveryStatus::Error);
        let plan = (idle && driver.settings.mode == CollaborationMode::Plan)
            .then(|| views::plan_approval(&rows, self.answered_plan.as_deref()))
            .flatten();
        let of = |kind| {
            driver
                .pending
                .iter()
                .filter(move |request| request.kind == kind)
        };
        let mut permissions: Vec<_> = of(RequestKind::Approval)
            .map(|request| views::permission(request, &self.thread_id, &rows))
            .collect();
        let plans = usize::from(plan.is_some());
        permissions.extend(plan);
        Snapshot {
            revision: self.transcript.revision(),
            status: views::snapshot_status(&driver.pending, plans, status),
            status_detail,
            tasks: views::tasks(&rows, &driver.subagents, &self.background),
            messages: self.goals.place(rows),
            history_cursor: self.cursor.clone(),
            permissions,
            questions: of(RequestKind::Question).map(views::questions).collect(),
            forms: of(RequestKind::Form).map(views::form).collect(),
            usage: views::usage(&driver.usage),
            queue: Vec::new(),
            goal: driver.goal.clone().flatten().as_ref().map(views::goal),
            controls: self.controls.clone(),
            last_turn_boundary_at: self.last_turn_boundary_at.clone(),
        }
    }

    /// The page before `cursor`, read from the native agent.
    pub async fn older(&self, driver: &CodexDriver, cursor: &str) -> Result<OlderPage, CodexError> {
        let page = driver
            .items(&self.thread_id, OLDER_PAGE, Some(cursor))
            .await?;
        Ok(OlderPage {
            messages: page
                .items
                .iter()
                .filter_map(|entry| self.entry(entry))
                .collect(),
            cursor: page.cursor,
        })
    }

    /// A subagent's own rows, or a background terminal's output, which
    /// Codex streams into the row of the command that started it.
    pub async fn task_output(
        &self,
        driver: &CodexDriver,
        task_id: &str,
        since: Option<&str>,
        cursor: Option<&str>,
    ) -> Result<TaskOutput, CodexError> {
        if self.terminal(task_id).is_some() {
            let Some(row) = self.transcript.get(task_id) else {
                return Ok(TaskOutput::Missing { version: None });
            };
            let tool = row.tool.as_ref();
            let running =
                tool.and_then(|tool| tool.state.as_ref()) == Some(&Value::from("inProgress"));
            let exit = tool
                .and_then(|tool| tool.input.as_ref()?["exitCode"].as_f64())
                .filter(|_| !running)
                .map(|code| format!("\n[exited with code {code}]\n"))
                .unwrap_or_default();
            return Ok(TaskOutput::text(
                format!("{}{exit}", row.text),
                false,
                since,
            ));
        }
        let page = driver.subagent_items(task_id, TASK_ITEMS, cursor).await?;
        let rows = page
            .items
            .iter()
            .filter_map(|entry| self.entry(entry))
            .collect();
        Ok(TaskOutput::messages(rows, page.cursor, since))
    }

    fn notification(
        &mut self,
        method: &str,
        params: &Value,
        driver: &CodexSnapshot,
        merging: bool,
    ) -> bool {
        if method == "thread/started" {
            self.nest_started(&params["thread"]);
            return false;
        }
        if let Some(thread) = params["threadId"].as_str()
            && thread != self.thread_id
        {
            return self.child_notification(thread, method, params, driver, merging);
        }
        match method {
            "thread/goal/updated" => {
                let goal = super::threads::goal(&params["goal"]);
                self.goals.observe(goal.as_ref().map(views::goal), false);
                true
            }
            "thread/goal/cleared" => {
                self.goals.observe(None, false);
                true
            }
            "item/started" | "item/completed" => {
                let Some(mut message) = self.project(&params["item"]) else {
                    return false;
                };
                items::item_times(method, params, &mut message);
                let started = spawned(std::slice::from_ref(&message));
                for (thread, item) in &started {
                    self.set_child(thread.clone(), item.clone());
                }
                // Only a snapshot carries the task list, so a task's row
                // asks for one.
                let task = matches!(
                    message.tool.as_ref().map(|tool| tool.name.as_str()),
                    Some("agent" | "subAgentActivity")
                ) || self.terminal(&message.id).is_some();
                self.replace(message, false, merging);
                !started.is_empty() || task
            }
            "item/fileChange/patchUpdated" => {
                if let Some(message) = items::patch_updated(params) {
                    self.replace(message, false, merging);
                }
                false
            }
            "turn/plan/updated" => {
                if let Some(message) = items::plan(params) {
                    self.replace(message, false, merging);
                }
                false
            }
            "error" => {
                if let Some(message) = items::error(params) {
                    self.replace(message, false, merging);
                }
                false
            }
            // The tasks and a proposed plan are read again once the turn
            // stops working.
            "turn/started" => false,
            "turn/completed" => true,
            "thread/status/changed" => match params["status"]["type"].as_str() {
                Some("active") => params["status"]["activeFlags"]
                    .as_array()
                    .is_some_and(|flags| {
                        flags
                            .iter()
                            .any(|flag| flag == "waitingOnApproval" || flag == "waitingOnUserInput")
                    }),
                Some("systemError") => true,
                Some("idle" | "notLoaded") => driver.active_turn.is_none(),
                _ => false,
            },
            _ => {
                if let Some(delta) = items::delta(method, params) {
                    match delta.tool {
                        Some(tool) if self.transcript.get(delta.id).is_none() => {
                            self.replace(
                                items::placeholder(delta.id, tool, delta.delta, None),
                                true,
                                merging,
                            );
                        }
                        _ => self.append(delta.id, delta.delta, None, merging),
                    }
                } else if let Some(message) = items::notice(method, params) {
                    self.replace(message, false, merging);
                }
                false
            }
        }
    }

    // A subagent thread may start before its spawnAgent item names it; it
    // nests under the newest spawn until the item does.
    fn nest_started(&mut self, thread: &Value) {
        let (Some(id), Some(parent)) = (thread["id"].as_str(), thread["parentThreadId"].as_str())
        else {
            return;
        };
        if parent != self.thread_id || self.child(id).is_some() {
            return;
        }
        let spawn = self.transcript.messages().iter().rev().find(|row| {
            let input = row.tool.as_ref().and_then(|tool| tool.input.as_ref());
            input.is_some_and(|input| input["tool"] == "spawnAgent")
                || subagent_start(row).is_some()
        });
        if let Some(spawn) = spawn.map(|row| row.id.clone()) {
            self.set_child(id.to_owned(), spawn);
        }
    }

    // Subagent threads add rows nested under the item that spawned them.
    // Their turns are theirs alone and never settle the agent's.
    fn child_notification(
        &mut self,
        thread: &str,
        method: &str,
        params: &Value,
        driver: &CodexSnapshot,
        merging: bool,
    ) -> bool {
        let parent = self.child(thread).map(str::to_owned);
        if matches!(
            method,
            "turn/started" | "turn/completed" | "thread/status/changed"
        ) {
            // The driver announces its own descendants' changes.
            let known = driver
                .subagents
                .iter()
                .any(|subagent| subagent.thread_id == thread);
            return parent.is_some() && !known;
        }
        let Some(parent) = parent else {
            return false;
        };
        let nested = |mut message: Message| {
            message.parent_id = Some(parent.clone());
            message
        };
        match method {
            "item/started" | "item/completed" => {
                if let Some(mut message) = self.project(&params["item"]) {
                    items::item_times(method, params, &mut message);
                    self.child_rows.insert(&message.id);
                    self.replace(nested(message), false, merging);
                }
            }
            "item/fileChange/patchUpdated" => {
                if let Some(message) = items::patch_updated(params) {
                    self.child_rows.insert(&message.id);
                    self.replace(nested(message), false, merging);
                }
            }
            _ => {
                let Some(delta) = items::delta(method, params) else {
                    return false;
                };
                // A delta before its item starts would otherwise make an
                // unnested row in the main transcript.
                if self.child_rows.contains(delta.id) || self.transcript.get(delta.id).is_some() {
                    self.append(delta.id, delta.delta, Some(&parent), merging);
                } else {
                    self.child_rows.insert(delta.id);
                    let placeholder = delta.tool.is_some();
                    let message = match delta.tool {
                        Some(tool) => {
                            items::placeholder(delta.id, tool, delta.delta, Some(&parent))
                        }
                        None => nested(Message::new(
                            delta.id,
                            Role::Assistant,
                            MessageKind::Text,
                            delta.delta,
                        )),
                    };
                    self.replace(message, placeholder, merging);
                }
            }
        }
        false
    }

    // Clients keep the row's start time on its completion, and a tool's
    // start does not wipe output that streamed before it.
    fn replace(&mut self, mut message: Message, placeholder: bool, merging: bool) {
        let known = self.transcript.get(&message.id);
        if merging && placeholder {
            // Output from before the read starts that row's delta stream;
            // the read's own row, if any, is the real one.
            self.seed_deltas
                .push((message.id.clone(), std::mem::take(&mut message.text)));
            if known.is_some() {
                return;
            }
        } else if let Some(known) = known {
            if merging {
                message.text = items::merge_text(&known.text, &message.text);
            } else if message.kind == MessageKind::Tool && message.text.is_empty() {
                message.text.clone_from(&known.text);
            }
        }
        if placeholder {
            self.placeholders.insert(message.id.clone());
        } else {
            self.placeholders.remove(&message.id);
        }
        let main = |transcript: &Transcript| {
            transcript
                .messages()
                .iter()
                .filter(|row| row.parent_id.is_none())
                .count()
        };
        let before =
            main(&self.transcript) + usize::from(known.is_none() && message.parent_id.is_none());
        self.transcript.upsert(message, true, false);
        if main(&self.transcript) < before {
            self.cursor_stale = true;
            self.gap.clear();
        }
    }

    fn append(&mut self, id: &str, delta: &str, parent: Option<&str>, merging: bool) {
        if merging {
            self.seed_deltas.push((id.to_owned(), delta.to_owned()));
        } else if self.transcript.get(id).is_some() {
            self.transcript.append(id, delta);
        } else {
            let message = Message {
                parent_id: parent.map(str::to_owned),
                ..Message::new(id, Role::Assistant, MessageKind::Text, "")
            };
            self.transcript.upsert(message, false, false);
            self.transcript.append(id, delta);
        }
    }

    // Deltas from the seed's flight extend the read only by what it lacks.
    fn finish_seed(&mut self) {
        let mut merged: Vec<(String, String)> = Vec::new();
        for (id, delta) in self.seed_deltas.drain(..) {
            match merged.iter_mut().find(|(known, _)| *known == id) {
                Some((_, text)) => text.push_str(&delta),
                None => merged.push((id, delta)),
            }
        }
        for (id, delta) in merged {
            if self.transcript.get(&id).is_some() {
                self.transcript.patch(&id, true, |row| {
                    row.text = items::merge_text(&row.text, &delta)
                });
            } else {
                let message = Message::new(id, Role::Assistant, MessageKind::Text, delta);
                self.transcript.upsert(message, true, false);
            }
        }
        self.placeholders.clear();
    }

    // While the agent's turn runs, a command stays in the foreground until
    // the agent moves past it.
    fn track_background(&mut self, terminals: Vec<(String, String)>, active: bool) {
        let rows = self.transcript.messages();
        for (item, process) in terminals {
            let index = rows.iter().position(|row| row.id == item);
            if active && index.is_none_or(|index| index + 1 == rows.len()) {
                continue;
            }
            self.background.retain(|(known, _)| *known != item);
            self.background.push((item, process));
            if self.background.len() > BACKGROUND {
                self.background.remove(0);
            }
        }
    }

    fn project(&self, item: &Value) -> Option<Message> {
        let mut images = self.images.as_ref().map(|images| lock(images));
        items::item(item, images.as_deref_mut())
    }

    // A listed entry, with the native item times the producer recorded.
    fn entry(&self, entry: &Value) -> Option<Message> {
        let mut message = self.project(&entry["item"])?;
        items::times(&mut message, &entry["startedAtMs"], &entry["completedAtMs"]);
        Some(message)
    }

    fn child(&self, thread: &str) -> Option<&str> {
        self.children
            .iter()
            .find(|(known, _)| known == thread)
            .map(|(_, item)| item.as_str())
    }

    fn set_child(&mut self, thread: String, item: String) {
        match self.children.iter_mut().find(|(known, _)| *known == thread) {
            Some(entry) => entry.1 = item,
            None => self.children.push((thread, item)),
        }
    }
}

fn subagent_start(row: &Message) -> Option<&str> {
    let tool = row
        .tool
        .as_ref()
        .filter(|tool| tool.name == "subAgentActivity")?;
    let input = tool
        .input
        .as_ref()
        .filter(|input| input["kind"] == "started")?;
    input["agentThreadId"].as_str()
}

/// The subagent threads rows started: spawnAgent calls, and the activity
/// rows newer builds report instead.
fn spawned(rows: &[Message]) -> Vec<(String, String)> {
    let mut threads = Vec::new();
    for row in rows {
        if let Some(thread) = subagent_start(row) {
            threads.push((thread.to_owned(), row.id.clone()));
            continue;
        }
        let Some(tool) = row.tool.as_ref().filter(|tool| tool.name == "agent") else {
            continue;
        };
        let input = tool
            .input
            .as_ref()
            .filter(|input| input["tool"] == "spawnAgent");
        let receivers = input.and_then(|input| input["receiverThreadIds"].as_array());
        for thread in receivers.into_iter().flatten().filter_map(Value::as_str) {
            threads.push((thread.to_owned(), row.id.clone()));
        }
    }
    threads
}
