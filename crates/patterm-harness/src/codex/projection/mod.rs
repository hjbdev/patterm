//! Codex's transcript: thread items and their deltas as rows, subagent rows
//! nested under the item that spawned them, and the requests, tasks, usage,
//! goal and controls a snapshot carries.

mod items;
mod notices;
mod notifications;
mod requests;
pub use requests::PLAN_REQUEST;
mod views;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use super::{
    CodexDriver, CodexError, CodexEvent, CodexSnapshot, CollaborationMode, RequestKind,
    SubagentThread,
};
use crate::goals::GoalLog;
use crate::projection::{
    Change, Controls, DeliveryStatus, ImageStore, Limits, McpFailure, Message, MessageKind,
    OlderPage, Role, Snapshot, Transcript, now_iso,
};
use crate::task_output::{self, TaskOutput};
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
const PENDING_CHILD_EVENTS: usize = 256;
const EVIDENCE_LIMIT: usize = 4096;
const CHILD_TOOL_IDS: usize = 64;

#[derive(Default)]
struct ChildEvidence {
    // Raw native spawn row IDs in the immediate parent's transcript.
    tool_ids: Vec<String>,
    // A short native name/path, never the spawn prompt.
    label: Option<String>,
}

#[derive(Clone)]
pub(super) struct ChildView {
    pub thread_id: String,
    pub parent_native_id: Option<String>,
    pub tool_ids: Vec<String>,
    pub label: Option<String>,
}

struct BufferedChild {
    method: String,
    params: Value,
    merging: bool,
}

struct SeedDelta {
    id: String,
    parent_id: Option<String>,
    delta: String,
}

pub struct CodexProjection {
    transcript: Transcript,
    images: Option<Arc<Mutex<ImageStore>>>,
    thread_id: String,
    // Spawn anchors and short labels per child. Verified ancestry comes from
    // the driver snapshot; the projection keeps no second ancestry graph.
    evidence: HashMap<String, ChildEvidence>,
    evidence_order: VecDeque<String>,
    // Child events held by thread until ancestry and a spawn anchor are
    // both known. Never guessed onto the newest spawn row.
    pending: HashMap<String, VecDeque<BufferedChild>>,
    // Subagent rows already created, keyed by their scoped row ID.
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
    seed_finished: bool,
    seed_deltas: Vec<SeedDelta>,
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
            evidence: HashMap::new(),
            evidence_order: VecDeque::new(),
            pending: HashMap::new(),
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
            seed_finished: false,
            seed_deltas: Vec::new(),
            controls: Controls::default(),
            config_tier: None,
            last_turn_boundary_at: None,
        }
    }

    pub fn transcript(&mut self) -> &mut Transcript {
        &mut self.transcript
    }

    /// What the agent is doing, as clients show it: a request waiting on
    /// the user outranks work.
    pub fn status(driver: &CodexSnapshot) -> DeliveryStatus {
        views::snapshot_status(&driver.pending, 0, views::delivery(driver.status))
    }

    /// A pending MCP elicitation, to shape its answer to the schema.
    pub fn form(
        driver: &CodexSnapshot,
        request_id: &str,
    ) -> Option<crate::elicitation::ElicitationForm> {
        let request = driver
            .pending
            .iter()
            .find(|request| request.id == request_id && request.kind == RequestKind::Form)?;
        let text = |key: &str| request.params.get(key).and_then(Value::as_str);
        Some(crate::elicitation::form(&crate::elicitation::Elicitation {
            id: &request.id,
            message: text("message").unwrap_or_default(),
            source: text("serverName").map(|server| format!("the {server} MCP server")),
            mode: text("mode"),
            schema: request.params.get("requestedSchema"),
            url: text("url"),
            ..Default::default()
        }))
    }

    /// The composer's selectors and commands, as last read.
    pub fn controls(&self) -> &Controls {
        &self.controls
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

    /// Reads the window natively: the agent's newest items, the spawned
    /// descendants from the native thread list, and the newest items of the
    /// subagents they spawned. Apply the driver events that arrived meanwhile
    /// afterwards; they are reconciled with the read.
    pub async fn seed(&mut self, driver: &CodexDriver) -> Result<(), CodexError> {
        let root = self.thread_id.clone();
        let page = driver.items(&root, LIMITS.main as u32, None).await?;
        let rows: Vec<Message> = page
            .items
            .iter()
            .filter_map(|entry| self.entry(entry))
            .collect();
        for row in &rows {
            for child in self.observe_message_spawn(&root, row) {
                driver.note_subagent(&root, &child);
            }
        }
        for row in rows {
            self.transcript.upsert(row, false, false);
        }
        // Discovery independent of the visible window and task cap.
        for discovered in driver.discover_subagents().await {
            self.note_evidence(&discovered.parent, &discovered.id, None, discovered.label);
        }
        let snapshot = driver.snapshot();
        self.trim_evidence(&snapshot.subagents);
        let skip = snapshot.subagents.len().saturating_sub(CHILD_THREADS);
        let children: Vec<String> = snapshot.subagents[skip..]
            .iter()
            .map(|thread| thread.thread_id.clone())
            .collect();
        for thread in children {
            let Ok(child) = driver.items(&thread, CHILD_ITEMS, None).await else {
                continue;
            };
            let mut rows = Vec::new();
            for entry in &child.items {
                if let Some(row) = self.entry(entry) {
                    for target in self.observe_message_spawn(&thread, &row) {
                        driver.note_subagent(&thread, &target);
                    }
                    rows.push(row);
                }
            }
            // Without a known spawn anchor, keep child rows out of the
            // parent transcript rather than placing them at its top level.
            let Some(anchor) = self.anchor_for(&snapshot.subagents, &thread) else {
                continue;
            };
            for mut row in rows {
                row.id = self.scoped_id(&thread, &row.id);
                row.parent_id = Some(anchor.clone());
                self.transcript.upsert(row, false, false);
            }
        }
        self.cursor = page.cursor;
        self.cursor_stale = false;
        self.history_unavailable = page.unavailable;
        let snapshot = driver.snapshot();
        self.trim_evidence(&snapshot.subagents);
        self.seeded_through = snapshot.revision;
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
                let pending = self.notification(method, params, driver, merging);
                let pending = pending | self.flush_pending(driver);
                self.trim_evidence(&driver.subagents);
                pending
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
            CodexEvent::McpFailed { server, error } => {
                self.transcript.publish(Change::McpFailed {
                    server: server.clone(),
                    error: error.clone(),
                });
                false
            }
            CodexEvent::Goal(_) | CodexEvent::Usage => false,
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
            let root = self.thread_id.clone();
            for row in &listing {
                for child in self.observe_message_spawn(&root, row) {
                    driver.note_subagent(&root, &child);
                }
            }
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
        // Only command rows can become shell tasks (views::tasks). Avoid
        // a native round trip under the projection lock for other threads.
        // Include the gap restored above, and retain previously seen tasks.
        let terminals = if self
            .gap
            .iter()
            .chain(self.transcript.messages())
            .any(|row| {
                row.tool
                    .as_ref()
                    .is_some_and(|tool| tool.name == "commandExecution")
            }) {
            driver.background_terminals().await
        } else {
            Vec::new()
        };
        let snapshot = driver.snapshot();
        self.track_background(terminals, snapshot.active_turn.is_some());
        let _ = self.flush_pending(&snapshot);
        self.trim_evidence(&snapshot.subagents);
        if self.config_tier.is_none() {
            self.config_tier = Some(driver.config_tier().await);
        }
        if let Ok(models) = driver.models().await {
            let tier = self.config_tier.clone().flatten();
            self.controls = views::controls(
                &models,
                &snapshot.settings,
                tier.as_deref(),
                snapshot.remote,
            );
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
            .then(|| requests::plan_approval(&rows, self.answered_plan.as_deref()))
            .flatten();
        let of = |kind| {
            driver
                .pending
                .iter()
                .filter(move |request| request.kind == kind)
        };
        let mut permissions: Vec<_> = of(RequestKind::Approval)
            .map(|request| requests::permission(request, &self.thread_id, &rows))
            .collect();
        let plans = usize::from(plan.is_some());
        permissions.extend(plan);
        Snapshot {
            revision: self.transcript.revision(),
            status: views::snapshot_status(&driver.pending, plans, status),
            status_detail,
            tasks: views::tasks(
                &rows,
                &self.child_views(&driver.subagents),
                &driver.subagents,
                &self.background,
            ),
            messages: self.goals.place(rows),
            history_cursor: self.cursor.clone(),
            permissions,
            questions: of(RequestKind::Question).map(requests::questions).collect(),
            forms: of(RequestKind::Form).map(requests::form).collect(),
            usage: views::usage(&driver.usage),
            queue: Vec::new(),
            goal: driver.goal.clone().flatten().as_ref().map(views::goal),
            controls: self.controls.clone(),
            last_turn_boundary_at: self.last_turn_boundary_at.clone(),
            // Servers fail within a second of the thread starting, before
            // anyone subscribes.
            mcp_failures: driver
                .mcp_failures
                .iter()
                .map(|(server, error)| McpFailure {
                    server: server.clone(),
                    error: error.clone(),
                })
                .collect(),
            history_unavailable: self.history_unavailable.then_some(true),
            auto_managed: None,
            auto_reviewing: None,
            auto_approved: Vec::new(),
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
            archived_messages: Vec::new(),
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
        // Only a direct, unambiguous child's own transcript is readable;
        // grandchildren keep interrupt scope but not parent output reads.
        let snapshot = driver.snapshot();
        if let Some(parent) = self.verified_parent(&snapshot.subagents, task_id)
            && parent != self.thread_id
        {
            return Err(CodexError::NotSubagent);
        }
        if self.terminal(task_id).is_some() {
            let Some(row) = self.transcript.get(task_id) else {
                return Ok(task_output::missing());
            };
            let tool = row.tool.as_ref();
            let running =
                tool.and_then(|tool| tool.state.as_ref()) == Some(&Value::from("inProgress"));
            let exit = tool
                .and_then(|tool| tool.input.as_ref()?["exitCode"].as_f64())
                .filter(|_| !running)
                .map(|code| format!("\n[exited with code {code}]\n"))
                .unwrap_or_default();
            return Ok(task_output::text(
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
        Ok(task_output::messages(rows, page.cursor, since))
    }

    // Clients keep the row's start time on its completion, and a tool's
    // start does not wipe output that streamed before it.
    fn replace(&mut self, mut message: Message, placeholder: bool, merging: bool) {
        let known = self.transcript.get(&message.id);
        if merging && placeholder {
            // Output from before the read starts that row's delta stream;
            // the read's own row, if any, is the real one.
            self.seed_deltas.push(SeedDelta {
                id: message.id.clone(),
                parent_id: message.parent_id.clone(),
                delta: std::mem::take(&mut message.text),
            });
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
            self.seed_deltas.push(SeedDelta {
                id: id.to_owned(),
                parent_id: parent.map(str::to_owned),
                delta: delta.to_owned(),
            });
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
        self.seed_finished = true;
        let mut merged: Vec<SeedDelta> = Vec::new();
        for delta in self.seed_deltas.drain(..) {
            match merged.iter_mut().find(|known| known.id == delta.id) {
                Some(known) => {
                    known.delta.push_str(&delta.delta);
                    if known.parent_id.is_none() {
                        known.parent_id = delta.parent_id;
                    }
                }
                None => merged.push(delta),
            }
        }
        for SeedDelta {
            id,
            parent_id,
            delta,
        } in merged
        {
            if self.transcript.get(&id).is_some() {
                self.transcript.patch(&id, true, |row| {
                    row.text = items::merge_text(&row.text, &delta);
                });
            } else {
                let message = Message {
                    parent_id,
                    ..Message::new(id, Role::Assistant, MessageKind::Text, delta)
                };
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

    /// The immediate native parent thread when the driver has verified the
    /// whole chain from the managed root; other threads stay hidden.
    fn verified_parent(&self, subagents: &[SubagentThread], thread: &str) -> Option<String> {
        if thread.is_empty() || thread == self.thread_id {
            return None;
        }
        let subagent = subagents.iter().find(|known| known.thread_id == thread)?;
        Some(
            subagent
                .parent_native_id
                .clone()
                .unwrap_or_else(|| self.thread_id.clone()),
        )
    }

    fn scoped_id(&self, thread: &str, id: &str) -> String {
        if thread == self.thread_id {
            id.to_owned()
        } else {
            format!("{thread}:{id}")
        }
    }

    fn anchor_for(&self, subagents: &[SubagentThread], thread: &str) -> Option<String> {
        let parent = self.verified_parent(subagents, thread)?;
        let raw = self.evidence.get(thread)?.tool_ids.first()?;
        Some(if parent == self.thread_id {
            raw.clone()
        } else {
            self.scoped_id(&parent, raw)
        })
    }

    fn child_views(&self, subagents: &[SubagentThread]) -> Vec<ChildView> {
        let mut children = Vec::new();
        let mut seen = HashSet::new();
        for subagent in subagents {
            if subagent.thread_id == self.thread_id || !seen.insert(subagent.thread_id.clone()) {
                continue;
            }
            let evidence = self.evidence.get(&subagent.thread_id);
            children.push(ChildView {
                thread_id: subagent.thread_id.clone(),
                parent_native_id: subagent.parent_native_id.clone(),
                tool_ids: evidence
                    .map(|evidence| evidence.tool_ids.clone())
                    .unwrap_or_default(),
                label: evidence.and_then(|evidence| evidence.label.clone()),
            });
        }
        children
    }

    /// Records a spawned child's spawning-row IDs and short label without
    /// guessing which concurrent spawn row belongs to which thread. The
    /// driver owns verified parent ancestry; this only remembers evidence
    /// needed to place rows and label tasks.
    fn note_evidence(
        &mut self,
        parent: &str,
        child: &str,
        tool_id: Option<&str>,
        label: Option<String>,
    ) -> bool {
        if child.is_empty() || child == self.thread_id || parent.is_empty() || parent == child {
            return false;
        }
        let mut changed = false;
        if !self.evidence.contains_key(child) {
            self.evidence_order.push_back(child.to_owned());
            changed = true;
        }
        let evidence = self.evidence.entry(child.to_owned()).or_default();
        if let Some(tool_id) = tool_id.filter(|id| !id.is_empty())
            && evidence.tool_ids.len() < CHILD_TOOL_IDS
            && !evidence.tool_ids.iter().any(|known| known == tool_id)
        {
            evidence.tool_ids.push(tool_id.to_owned());
            changed = true;
        }
        if let Some(label) = label
            .map(|label| label.trim().to_owned())
            .filter(|label| !label.is_empty())
            && evidence.label.is_none()
        {
            evidence.label = Some(label);
            changed = true;
        }
        changed
    }

    // Bound spawn evidence, evicting old unverified children before any child
    // the driver currently reports as a verified descendant.
    fn trim_evidence(&mut self, subagents: &[SubagentThread]) {
        if self.evidence.len() <= EVIDENCE_LIMIT {
            return;
        }
        let protected: HashSet<&str> = subagents
            .iter()
            .map(|subagent| subagent.thread_id.as_str())
            .collect();
        let mut deferred = Vec::new();
        while self.evidence.len() > EVIDENCE_LIMIT {
            let Some(oldest) = self.evidence_order.pop_front() else {
                break;
            };
            if !self.evidence.contains_key(&oldest) {
                continue;
            }
            if protected.contains(oldest.as_str()) {
                deferred.push(oldest);
            } else {
                self.evidence.remove(&oldest);
            }
        }
        for oldest in deferred.into_iter().rev() {
            self.evidence_order.push_front(oldest);
        }
    }

    /// Reads spawn/activity evidence from a row emitted by `source`.
    fn observe_message_spawn(&mut self, source: &str, row: &Message) -> Vec<String> {
        let mut children = Vec::new();
        let Some(tool) = &row.tool else {
            return children;
        };
        let Some(input) = tool.input.as_ref() else {
            return children;
        };
        if tool.name == "subAgentActivity" {
            let Some(thread) = input["agentThreadId"]
                .as_str()
                .filter(|thread| !thread.is_empty())
            else {
                return children;
            };
            let label = input["path"]
                .as_str()
                .filter(|path| !path.is_empty())
                .map(|path| items::subagent_label(&Value::String(path.to_owned())));
            let tool_id = (input["kind"].as_str() == Some("started")).then_some(row.id.as_str());
            self.note_evidence(source, thread, tool_id, label);
            children.push(thread.to_owned());
            return children;
        }
        if tool.name != "agent" || input["tool"] != "spawnAgent" {
            return children;
        }
        for thread in input["receiverThreadIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|thread| !thread.is_empty())
        {
            self.note_evidence(source, thread, Some(&row.id), None);
            children.push(thread.to_owned());
        }
        children
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::{CodexSettings, CodexStatus, CodexUsage};
    use serde_json::json;

    fn snapshot(subagents: Vec<SubagentThread>) -> CodexSnapshot {
        CodexSnapshot {
            revision: 1,
            thread_id: "root".into(),
            status: CodexStatus::Idle,
            status_detail: None,
            active_turn: None,
            pending: Vec::new(),
            subagents,
            settings: CodexSettings::default(),
            usage: CodexUsage::default(),
            goal: None,
            mcp_failures: Vec::new(),
            remote: false,
        }
    }

    fn subagent(thread: &str, parent: Option<&str>) -> SubagentThread {
        SubagentThread {
            thread_id: thread.into(),
            parent_native_id: parent.map(str::to_owned),
            status: Some(CodexStatus::Working),
            active_turn: None,
            last_turn: None,
        }
    }

    fn notification(revision: u64, method: &str, params: Value) -> Event<CodexEvent> {
        Event {
            revision,
            event: CodexEvent::Notification {
                method: method.into(),
                params,
            },
        }
    }

    #[test]
    fn spawn_evidence_is_bounded_and_scopes_late_child_events() {
        let mut projection = CodexProjection::new("root", None);
        projection.note_evidence("root", "child_a", Some("spawn_a"), Some("alpha".into()));
        projection.note_evidence("root", "child_b", Some("spawn_b"), Some("beta".into()));
        let unverified = snapshot(Vec::new());
        let delta = |thread: &str, id: &str, text: &str| {
            notification(
                1,
                "item/agentMessage/delta",
                json!({ "threadId": thread, "itemId": id, "delta": text }),
            )
        };
        projection.apply(&delta("child_a", "shared", "one"), &unverified);
        projection.apply(&delta("child_b", "shared", "two"), &unverified);
        assert!(projection.transcript().get("child_a:shared").is_none());
        assert!(projection.transcript().get("child_b:shared").is_none());

        let verified = snapshot(vec![subagent("child_a", None), subagent("child_b", None)]);
        projection.apply(
            &notification(
                2,
                "thread/status/changed",
                json!({ "threadId": "root", "status": { "type": "idle" } }),
            ),
            &verified,
        );
        let a = projection.transcript().get("child_a:shared").cloned();
        let b = projection.transcript().get("child_b:shared").cloned();
        assert_eq!(
            a.as_ref().and_then(|row| row.parent_id.as_deref()),
            Some("spawn_a")
        );
        assert_eq!(a.as_ref().map(|row| row.text.as_str()), Some("one"));
        assert_eq!(
            b.as_ref().and_then(|row| row.parent_id.as_deref()),
            Some("spawn_b")
        );
        assert_eq!(b.as_ref().map(|row| row.text.as_str()), Some("two"));
        assert!(
            projection
                .transcript()
                .messages()
                .iter()
                .all(|row| row.id != "shared")
        );

        let views = projection.child_views(&verified.subagents);
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].tool_ids, ["spawn_a"]);
        assert_eq!(views[1].label.as_deref(), Some("beta"));
    }

    #[test]
    fn spawn_evidence_and_tool_ids_are_bounded() {
        let mut projection = CodexProjection::new("root", None);
        for index in 0..(EVIDENCE_LIMIT + 50) {
            projection.note_evidence(
                "root",
                &format!("child-{index}"),
                Some(&format!("tool-{index}")),
                None,
            );
        }
        projection.trim_evidence(&[]);
        assert_eq!(projection.evidence.len(), EVIDENCE_LIMIT);
        assert!(!projection.evidence.contains_key("child-0"));
        let last = format!("child-{}", EVIDENCE_LIMIT + 49);
        assert!(projection.evidence.contains_key(&last));
        assert!(projection.evidence_order.len() <= EVIDENCE_LIMIT + 1);

        // A verified active child keeps its evidence while unverified spam
        // is trimmed.
        let verified = vec![subagent(&last, None)];
        for index in 0..(EVIDENCE_LIMIT * 2) {
            projection.note_evidence(
                "root",
                &format!("spam-{index}"),
                Some(&format!("spam-tool-{index}")),
                None,
            );
        }
        projection.trim_evidence(&verified);
        assert_eq!(projection.evidence.len(), EVIDENCE_LIMIT);
        assert!(projection.evidence.contains_key(&last));
        assert!(!projection.evidence.contains_key("spam-0"));

        for index in 0..(CHILD_TOOL_IDS + 10) {
            projection.note_evidence("root", "tool-child", Some(&format!("tool-{index}")), None);
        }
        assert_eq!(
            projection
                .evidence
                .get("tool-child")
                .map(|evidence| evidence.tool_ids.len()),
            Some(CHILD_TOOL_IDS)
        );
    }

    #[test]
    fn verified_ancestry_and_anchors_come_from_the_driver_snapshot() {
        let mut projection = CodexProjection::new("root", None);
        projection.note_evidence("root", "child", Some("spawn"), Some("child".into()));
        projection.note_evidence("child", "grand", Some("spawn-g"), None);
        let subagents = vec![subagent("child", None), subagent("grand", Some("child"))];
        assert_eq!(
            projection.verified_parent(&subagents, "child").as_deref(),
            Some("root")
        );
        assert_eq!(
            projection.verified_parent(&subagents, "grand").as_deref(),
            Some("child")
        );
        assert_eq!(
            projection.anchor_for(&subagents, "child").as_deref(),
            Some("spawn")
        );
        assert_eq!(
            projection.anchor_for(&subagents, "grand").as_deref(),
            Some("child:spawn-g")
        );
        assert_eq!(projection.verified_parent(&[], "child"), None);
        assert_eq!(projection.anchor_for(&[], "child"), None);
    }
}
