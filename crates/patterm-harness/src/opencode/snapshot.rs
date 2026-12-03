//! What a reader needs to show a session from nothing: its native rows,
//! what waits on the user, the queue, tasks and usage, and the status the
//! stream and the native reads agree on.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::SystemTime;

use hyper::Method;
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use super::activity::{Activity, Native};
use super::transport::{Cli, component, location};
use super::{
    OpenCodeError, OpenCodeEvent, OpenCodeGoal, OpenCodeSession, OpenCodeStatus, Shared, Subagent,
    goal, native_time, rows, subagent_session, text,
};
use crate::{FormAction, PermissionReply, lock};

const WINDOW: usize = 200;
const OLDER_PAGE: usize = 50;
// How many subagents a snapshot nests, and how much of each.
const CHILD_SESSIONS: usize = 8;
const CHILD_MESSAGES: usize = 40;
const TASKS: usize = 20;
// Task drawer page size, and how much of a shell's output it shows.
const TASK_PAGE: usize = 100;
const SHELL_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone)]
pub struct OpenCodeSnapshot {
    /// Events with a later revision are not reflected here.
    pub revision: u64,
    /// None when the reads cannot say, or while the stream holds back an
    /// end: keep showing what is shown.
    pub status: Option<OpenCodeStatus>,
    /// The newest window of native message rows, oldest first.
    pub rows: Vec<Value>,
    /// Older rows exist; `cursor` reads them.
    pub truncated: bool,
    pub cursor: Option<String>,
    /// Recent rows of the newest subagents this window's tools started.
    pub subagents: Vec<SubagentRows>,
    pub permissions: Vec<PendingRequest>,
    pub forms: Vec<PendingRequest>,
    /// The native inbox, then prompts that never arrived.
    pub queue: Vec<Queued>,
    pub tasks: Vec<OpenCodeTask>,
    pub usage: OpenCodeUsage,
    pub goal: Option<OpenCodeGoal>,
    /// Changes when [`OpenCodeSession::controls`] would answer differently.
    pub controls_revision: String,
    /// Event types the driver did not know, counted so protocol drift shows.
    pub unhandled: BTreeMap<String, u64>,
}

#[derive(Debug, Clone)]
pub struct SubagentRows {
    pub subagent: Subagent,
    /// Oldest first.
    pub rows: Vec<Value>,
}

/// A permission or form waiting on the user, as OpenCode lists it.
#[derive(Debug, Clone)]
pub struct PendingRequest {
    pub id: String,
    /// The session that asked: this one, or a subagent under it, whose
    /// request pauses this session's turn.
    pub session_id: String,
    pub subagent: bool,
    pub request: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queued {
    pub id: String,
    pub text: String,
    pub delivery: QueueDelivery,
    pub files: usize,
    pub created_at: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueDelivery {
    Steer,
    Queue,
    /// Accepted, then gone from the inbox without reaching the transcript.
    Undelivered,
}

/// A subagent session or background shell started by a tool in the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeTask {
    /// The subagent's session id, or the shell's `sh_…` id.
    pub id: String,
    pub label: String,
    /// `shell`, or the subagent's agent name.
    pub kind: String,
    pub status: TaskStatus,
    /// Shells are never stopped: removing one deletes its output.
    pub stoppable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenCodeUsage {
    /// The newest model request's context. Unknown after a compaction until
    /// the next request: OpenCode does not report the compacted size.
    pub context_tokens: Option<u64>,
    pub context_window: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub last_model_activity_at: Option<SystemTime>,
}

#[derive(Debug, Clone)]
pub struct OlderRows {
    /// Oldest first.
    pub rows: Vec<Value>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone)]
pub enum TaskOutput {
    /// A page of a subagent session's own rows, oldest first.
    Messages {
        rows: Vec<Value>,
        cursor: Option<String>,
    },
    /// The end of a background shell's output.
    Text { text: String, truncated: bool },
    /// The daemon no longer has the shell.
    Missing,
}

// One newest-first page of a session's rows.
struct Page {
    rows: Vec<Value>,
    cursor: Value,
}

impl Page {
    // The cursor to the rows before a full page.
    fn next(&self, size: usize) -> Option<String> {
        (self.rows.len() >= size)
            .then(|| text(&self.cursor, "next").map(str::to_owned))
            .flatten()
    }

    fn oldest_first(mut self) -> Vec<Value> {
        self.rows.reverse();
        self.rows
    }
}

impl OpenCodeSession {
    pub async fn snapshot(&self) -> Result<OpenCodeSnapshot, OpenCodeError> {
        // The event boundary and the stream's state are taken before the
        // native reads: an event that lands during a read keeps a newer
        // revision, so the reader applies it again instead of losing it.
        let (revision, watched) = self.state(|session| {
            let watched = session
                .watch
                .as_ref()
                .map(|watch| (watch.generation, watch.activity.version));
            (session.out.revision, watched)
        })?;
        let read_at = Instant::now();
        let window = format!("limit={WINDOW}&order=desc");
        let (page, own_permissions, own_forms, active, children, inbox, shells, goal) = tokio::join!(
            self.shared.page(&self.cli, &self.id, &window),
            self.get("/permission"),
            self.get("/form"),
            self.shared.get(&self.cli, "/api/session/active"),
            self.child_requests(),
            // Older daemons without the inbox route simply show no queue.
            self.get("/inbox"),
            self.running_shells(),
            self.read_goal(),
        );
        let (page, active, inbox) = (page?, active?, inbox.ok());
        let own = |listing: Value| {
            rows(&listing)
                .iter()
                .filter_map(|row| {
                    Some(PendingRequest {
                        id: row["id"].as_str()?.to_owned(),
                        session_id: self.id.clone(),
                        subagent: false,
                        request: row.clone(),
                    })
                })
                .collect::<Vec<_>>()
        };
        let (mut permissions, mut forms) = (own(own_permissions?), own(own_forms?));
        permissions.extend(children.0);
        forms.extend(children.1);

        let (subagents, info, undelivered) = tokio::join!(
            self.subagent_rows(&page.rows),
            self.info(),
            self.settle_tracked(&page.rows, inbox.as_ref().map(rows)),
        );
        let usage = self.usage(&page.rows, &info).await;
        let controls_revision = self.controls_revision(&info)?;
        let tasks = tasks(&page.rows, &self.id, &active, &shells);
        let mut queue: Vec<Queued> = inbox
            .as_ref()
            .map_or(&[][..], rows)
            .iter()
            .filter(|item| item["type"] == "user")
            .filter_map(|item| {
                Some(Queued {
                    id: item["id"].as_str()?.to_owned(),
                    text: item["payload"]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    delivery: if item["delivery"] == "steer" {
                        QueueDelivery::Steer
                    } else {
                        QueueDelivery::Queue
                    },
                    files: 0,
                    created_at: None,
                })
            })
            .collect();
        queue.extend(undelivered);

        let mut state = lock(&self.shared.state);
        // Replies go to the session that asked.
        for request in permissions.iter().chain(&forms) {
            state
                .request_owners
                .insert(&request.id, request.session_id.clone());
        }
        let session = state
            .sessions
            .get_mut(&self.id)
            .ok_or_else(|| OpenCodeError::refused("OpenCode Integrated session is not active"))?;
        // Later tool events carry only the id, and a subagent tool is known
        // by its name.
        for (id, name) in tool_parts(&page.rows)
            .filter_map(|(_, part)| Some((part["id"].as_str()?, part["name"].as_str()?)))
        {
            session.tools.insert(id, name.to_owned());
        }
        let native = Native {
            session: &self.id,
            active: &active,
            rows: &page.rows,
            requests: permissions
                .iter()
                .chain(&forms)
                .map(|request| (request.id.clone(), request.session_id.clone()))
                .collect(),
            forms: forms.iter().map(|form| form.id.clone()).collect(),
        };
        // Without an open stream the snapshot decides alone, as it does
        // when the subscription changed during the reads.
        let mut alone = Activity::default();
        let (activity, version) = match (&mut session.watch, watched) {
            (Some(watch), Some((generation, version))) if watch.generation == generation => {
                (&mut watch.activity, version)
            }
            _ => (&mut alone, 0),
        };
        let status = activity.reconcile(version, read_at, native)?;
        let unhandled = session.unhandled.clone();
        drop(state);
        Ok(OpenCodeSnapshot {
            revision,
            status,
            truncated: page.rows.len() >= WINDOW,
            cursor: text(&page.cursor, "next")
                .or_else(|| page.cursor.as_str().filter(|cursor| !cursor.is_empty()))
                .map(str::to_owned),
            rows: page.oldest_first(),
            subagents,
            permissions,
            forms,
            queue,
            tasks,
            usage,
            goal,
            controls_revision,
            unhandled,
        })
    }

    /// The page of rows before `cursor`, from a snapshot or an earlier page.
    pub async fn older_rows(&self, cursor: &str) -> Result<OlderRows, OpenCodeError> {
        // A cursor encodes the native order and direction. OpenCode rejects
        // a request that combines it with an explicit order parameter.
        let query = format!("limit={OLDER_PAGE}&cursor={}", component(cursor));
        let page = self.shared.page(&self.cli, &self.id, &query).await?;
        Ok(OlderRows {
            cursor: page.next(OLDER_PAGE),
            rows: page.oldest_first(),
        })
    }

    /// A subagent session's own rows, or the end of a background shell's
    /// output. Ownership is checked with the daemon, so it still works
    /// after a restart clears what Patterm had cached.
    pub async fn task_output(
        &self,
        task_id: &str,
        cursor: Option<&str>,
    ) -> Result<TaskOutput, OpenCodeError> {
        if task_id.starts_with("sh_") {
            return self.shell_output(task_id).await;
        }
        if !self
            .shared
            .descends_from(&self.cli, task_id, &self.id)
            .await?
        {
            return Err(OpenCodeError::refused(
                "That subagent does not belong to this session",
            ));
        }
        let query = match cursor {
            Some(cursor) => format!("limit={TASK_PAGE}&cursor={}", component(cursor)),
            None => format!("limit={TASK_PAGE}&order=desc"),
        };
        let page = self.shared.page(&self.cli, task_id, &query).await?;
        Ok(TaskOutput::Messages {
            cursor: page.next(TASK_PAGE),
            rows: page.oldest_first(),
        })
    }

    // The daemon keeps a shell and its output file until it is removed,
    // which also deletes the output, so Patterm reads shells but never
    // stops them.
    async fn shell_output(&self, shell_id: &str) -> Result<TaskOutput, OpenCodeError> {
        let route = format!("/api/shell/{}", component(shell_id));
        let query = location(&self.cli.cwd);
        let shell = match self
            .shared
            .get(&self.cli, &format!("{route}?{query}"))
            .await
        {
            Ok(shell) => shell,
            Err(error) if error.status() == Some(404) => return Ok(TaskOutput::Missing),
            Err(error) => return Err(error),
        };
        let shell = &shell["data"];
        let owned = match shell["metadata"]["sessionID"].as_str() {
            Some(owner) if owner == self.id => true,
            Some(owner) => {
                self.shared
                    .descends_from(&self.cli, owner, &self.id)
                    .await?
            }
            None => false,
        };
        if !owned {
            return Err(OpenCodeError::refused(
                "That shell does not belong to this session",
            ));
        }
        // Any read reports the output size; the daemon rejects an empty one.
        let probe = self
            .shared
            .get(&self.cli, &format!("{route}/output?{query}&limit=1"))
            .await?;
        let size = probe["data"]["size"].as_u64().unwrap_or(0);
        let start = size.saturating_sub(SHELL_BYTES);
        let output = self
            .shared
            .get(
                &self.cli,
                &format!("{route}/output?{query}&cursor={start}&limit={SHELL_BYTES}"),
            )
            .await?;
        let mut text = output["data"]["output"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if let Some(exit) = shell["exit"].as_i64()
            && shell["status"] != "running"
        {
            text.push_str(&format!("\n[exited with code {exit}]\n"));
        }
        Ok(TaskOutput::Text {
            text,
            truncated: start > 0,
        })
    }

    /// Subagent sessions are the background tasks here; stopping one
    /// interrupts that child session only.
    pub async fn stop_task(&self, task_id: &str) -> Result<(), OpenCodeError> {
        let child = lock(&self.shared.state)
            .parents
            .get(task_id)
            .is_some_and(|parent| parent.as_deref() == Some(&self.id));
        if !child {
            return Err(OpenCodeError::refused(
                "That subagent does not belong to this session",
            ));
        }
        let route = format!("/api/session/{}/interrupt", component(task_id));
        self.shared
            .api(&self.cli, Method::POST, &route, None)
            .await
            .map(drop)
    }

    pub async fn answer_permission(
        &self,
        request_id: &str,
        reply: PermissionReply,
    ) -> Result<(), OpenCodeError> {
        let mut body = json!({ "decision": match reply {
            PermissionReply::Once => "once",
            PermissionReply::Always => "always",
            PermissionReply::Reject(_) => "reject",
        } });
        if let PermissionReply::Reject(Some(message)) = reply {
            body["message"] = message.into();
        }
        let route = format!(
            "/api/session/{}/permission/{}/reply",
            component(&self.request_session(request_id)?),
            component(request_id)
        );
        self.shared
            .api(&self.cli, Method::POST, &route, Some(body))
            .await
            .map(drop)
    }

    /// Answers a native form with its fields' native JSON values, as given.
    /// OpenCode has no separate decline: both decline and cancel cancel the
    /// form.
    pub async fn answer_form(
        &self,
        form_id: &str,
        action: FormAction,
        answer: Map<String, Value>,
    ) -> Result<(), OpenCodeError> {
        let route = format!(
            "/api/session/{}/form/{}",
            component(&self.request_session(form_id)?),
            component(form_id)
        );
        let sent = if action == FormAction::Accept {
            let body = json!({ "answer": answer });
            self.shared
                .api(
                    &self.cli,
                    Method::POST,
                    &format!("{route}/reply"),
                    Some(body),
                )
                .await
        } else {
            self.shared
                .api(&self.cli, Method::DELETE, &route, None)
                .await
        };
        sent.map(drop)
    }

    // Replies go to the session that asked, and only when it is this
    // agent's own session or one of its subagents.
    fn request_session(&self, request_id: &str) -> Result<String, OpenCodeError> {
        let state = lock(&self.shared.state);
        let Some(owner) = state
            .request_owners
            .get(request_id)
            .filter(|owner| **owner != self.id)
        else {
            return Ok(self.id.clone());
        };
        let mut current = owner;
        for _ in 0..8 {
            match state.parents.get(current) {
                Some(Some(parent)) if *parent == self.id => return Ok(owner.clone()),
                Some(Some(parent)) => current = parent,
                _ => break,
            }
        }
        Err(OpenCodeError::refused(
            "That request does not belong to this session",
        ))
    }

    /// The native session's own record, or null when it cannot be read.
    pub(super) async fn info(&self) -> Value {
        match self.get("").await {
            Ok(mut session) => session["data"].take(),
            Err(_) => Value::Null,
        }
    }

    // The plugin's own state wins. A read that fails, as on daemons without
    // the goal plugin, keeps what the events said, as does one that a
    // change event overtook.
    async fn read_goal(&self) -> Option<OpenCodeGoal> {
        let seen = self.state(|session| session.goal_events).ok()?;
        let body = json!({ "input": { "sessionID": self.id } });
        let read = self
            .shared
            .api(
                &self.cli,
                Method::POST,
                "/api/rpc/opencode.goal/get",
                Some(body),
            )
            .await;
        self.state(|session| {
            if let Ok(read) = &read
                && session.goal_events == seen
            {
                session.goal = goal(&read["output"]);
            }
            session.goal.clone()
        })
        .ok()
        .flatten()
    }

    // Subagent requests are directory-wide and include every daemon session,
    // so only those descending from this session are kept. Older daemons
    // without the directory routes still show the session's own requests.
    async fn child_requests(&self) -> (Vec<PendingRequest>, Vec<PendingRequest>) {
        let query = location(&self.cli.cwd);
        let (permissions, forms) = (
            format!("/api/permission/request?{query}"),
            format!("/api/form?{query}"),
        );
        let (permissions, forms) = tokio::join!(
            self.shared.get(&self.cli, &permissions),
            self.shared.get(&self.cli, &forms),
        );
        (
            self.descendants(permissions).await,
            self.descendants(forms).await,
        )
    }

    async fn descendants(&self, listing: Result<Value, OpenCodeError>) -> Vec<PendingRequest> {
        let mut kept = Vec::new();
        for row in listing.as_ref().map_or(&[][..], rows) {
            let (Some(id), Some(owner)) = (row["id"].as_str(), row["sessionID"].as_str()) else {
                continue;
            };
            if owner != self.id
                && self
                    .shared
                    .descends_from(&self.cli, owner, &self.id)
                    .await
                    .unwrap_or(false)
            {
                kept.push(PendingRequest {
                    id: id.to_owned(),
                    session_id: owner.to_owned(),
                    subagent: true,
                    request: row.clone(),
                });
            }
        }
        kept
    }

    // Running shells; older daemons without the route show none as running.
    // Owners are learned as soon as the listing lands, so later shell ends
    // route to their session.
    async fn running_shells(&self) -> HashSet<String> {
        let route = format!("/api/shell?{}", location(&self.cli.cwd));
        let Ok(listing) = self.shared.get(&self.cli, &route).await else {
            return HashSet::new();
        };
        let mut state = lock(&self.shared.state);
        for shell in rows(&listing) {
            let (Some(id), Some(owner)) = (
                shell["id"].as_str(),
                shell["metadata"]["sessionID"].as_str(),
            ) else {
                continue;
            };
            state.shell_owners.insert(id, owner.to_owned());
            // A listed shell whose end arrived before its owner was known
            // left that owner's snapshot showing it running.
            if state.unowned_shell_ends.remove(id).is_some()
                && let Some(session) = state.sessions.get_mut(owner)
                && session.watch.is_some()
            {
                session.out.emit(OpenCodeEvent::Stale);
            }
        }
        rows(&listing)
            .iter()
            .filter_map(|shell| shell["id"].as_str().map(str::to_owned))
            .collect()
    }

    // Recent rows of each subagent session named by a subagent tool in the
    // window, with that tool's call so nesting survives a reload.
    async fn subagent_rows(&self, rows: &[Value]) -> Vec<SubagentRows> {
        // A running subagent tool's stored state can lack the session it
        // started, which only its live progress named.
        let known: HashMap<String, String> = {
            let state = lock(&self.shared.state);
            state
                .subagents
                .iter()
                .filter(|(child, _)| {
                    state.parents.get(child).and_then(Option::as_deref) == Some(&self.id)
                })
                .map(|(child, subagent)| (subagent.tool_call_id.clone(), child.clone()))
                .collect()
        };
        // Rows arrive newest first; walking them oldest first keeps the
        // newest subagents.
        let mut found: Vec<Subagent> = Vec::new();
        let mut parts: Vec<_> = tool_parts(rows).collect();
        parts.reverse();
        for (message, part) in parts {
            let (Some(message_id), Some(tool)) = (message["id"].as_str(), part["id"].as_str())
            else {
                continue;
            };
            let named = subagent_session(text(part, "name"), &part["state"]["metadata"], &self.id);
            let Some(child) = named.or_else(|| known.get(tool).map(String::as_str)) else {
                continue;
            };
            let subagent = Subagent {
                session_id: child.to_owned(),
                message_id: message_id.to_owned(),
                tool_call_id: tool.to_owned(),
            };
            match found.iter_mut().find(|held| held.session_id == child) {
                Some(held) => *held = subagent,
                None => found.push(subagent),
            }
        }
        let recent = found.split_off(found.len().saturating_sub(CHILD_SESSIONS));
        {
            let mut state = lock(&self.shared.state);
            for subagent in &recent {
                state
                    .subagents
                    .insert(&subagent.session_id, subagent.clone());
                state
                    .parents
                    .insert(&subagent.session_id, Some(self.id.clone()));
            }
        }
        let mut nested = Vec::new();
        for subagent in recent {
            let query = format!("limit={CHILD_MESSAGES}&order=desc");
            let rows = self
                .shared
                .page(&self.cli, &subagent.session_id, &query)
                .await
                .map(Page::oldest_first)
                .unwrap_or_default();
            nested.push(SubagentRows { subagent, rows });
        }
        nested
    }

    // Session totals from the session's record, context from the newest
    // assistant message, and the window from that message's model. Each
    // assistant message is one model request, so the newest one's start is
    // the latest activity. Best effort: usage never blocks the transcript.
    async fn usage(&self, rows: &[Value], info: &Value) -> OpenCodeUsage {
        let count = |value: &Value| value.as_u64().unwrap_or(0);
        let filled = |value: &Value| value.as_object().is_some_and(|map| !map.is_empty());
        // A newer finished compaction makes that context stale.
        let latest = rows.iter().find(|row| {
            (row["type"] == "assistant" && filled(&row["tokens"]))
                || (row["type"] == "compaction" && row["status"] == "completed")
        });
        let request = latest.filter(|row| row["type"] == "assistant");
        let context = request.map_or(0, |row| {
            let tokens = &row["tokens"];
            count(&tokens["input"])
                + count(&tokens["cache"]["read"])
                + count(&tokens["cache"]["write"])
        });
        let windows = self.shared.model_windows(&self.cli).await;
        let window = latest.and_then(|row| {
            let model = &row["model"];
            let key = format!(
                "{}/{}",
                model["providerID"].as_str().unwrap_or_default(),
                model["id"].as_str().unwrap_or_default()
            );
            windows.get(&key).copied()
        });
        let started = rows
            .iter()
            .find(|row| row["type"] == "assistant")
            .and_then(|row| native_time(row["time"].get("created")));
        let totals = &info["tokens"];
        let total = filled(totals);
        OpenCodeUsage {
            context_tokens: Some(context).filter(|context| *context > 0),
            context_window: window,
            input_tokens: total.then(|| {
                count(&totals["input"])
                    + count(&totals["cache"]["read"])
                    + count(&totals["cache"]["write"])
            }),
            output_tokens: total.then(|| count(&totals["output"]) + count(&totals["reasoning"])),
            cost_usd: info["cost"].as_f64(),
            last_model_activity_at: started,
        }
    }
}

impl Shared {
    // The newest-first bounded read lets a long session still see and
    // confirm its latest message.
    async fn page(&self, cli: &Cli, session: &str, query: &str) -> Result<Page, OpenCodeError> {
        let route = format!("/api/session/{}/message?{query}", component(session));
        let mut listing = self.get(cli, &route).await?;
        Ok(Page {
            rows: match listing["data"].take() {
                Value::Array(rows) => rows,
                _ => Vec::new(),
            },
            cursor: listing["cursor"].take(),
        })
    }

    /// Walks the sessions' parents upwards. Depth is bounded so a malformed
    /// cycle cannot loop.
    pub(super) async fn descends_from(
        &self,
        cli: &Cli,
        session: &str,
        root: &str,
    ) -> Result<bool, OpenCodeError> {
        let mut current = session.to_owned();
        for _ in 0..8 {
            let cached = lock(&self.state).parents.get(&current).cloned();
            let parent = match cached {
                Some(parent) => parent,
                None => {
                    let route = format!("/api/session/{}", component(&current));
                    let info = self.get(cli, &route).await?;
                    let parent = text(&info["data"], "parentID").map(str::to_owned);
                    lock(&self.state).parents.insert(&current, parent.clone());
                    parent
                }
            };
            match parent {
                Some(parent) if parent == root => return Ok(true),
                Some(parent) => current = parent,
                None => return Ok(false),
            }
        }
        Ok(false)
    }

    // Model context windows by `provider/id`. A failed read is not kept.
    async fn model_windows(&self, cli: &Cli) -> Arc<HashMap<String, u64>> {
        let mut windows = self.windows.lock().await;
        if let Some(windows) = &*windows {
            return windows.clone();
        }
        let route = format!("/api/model?{}", location(&cli.cwd));
        let Ok(listing) = self.get(cli, &route).await else {
            return Arc::default();
        };
        let read: Arc<HashMap<String, u64>> = Arc::new(
            rows(&listing)
                .iter()
                .filter_map(|model| {
                    let context = model["limit"]["context"]
                        .as_u64()
                        .filter(|context| *context > 0)?;
                    let id = text(model, "id").or_else(|| text(model, "modelID"))?;
                    let provider = model["providerID"].as_str().unwrap_or_default();
                    Some((format!("{provider}/{id}"), context))
                })
                .collect(),
        );
        *windows = Some(read.clone());
        read
    }
}

// Each assistant message's tool parts, with the message.
fn tool_parts(rows: &[Value]) -> impl Iterator<Item = (&Value, &Value)> {
    rows.iter()
        .filter(|message| message["type"] == "assistant")
        .flat_map(|message| {
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|part| part["type"] == "tool")
                .map(move |part| (message, part))
        })
}

// Each subagent tool in the window is a task; the daemon's active-session
// map says whether its session is still running. Background shells named by
// shell tools are tasks too.
fn tasks(
    rows: &[Value],
    own: &str,
    active: &Value,
    running_shells: &HashSet<String>,
) -> Vec<OpenCodeTask> {
    let mut tasks: Vec<OpenCodeTask> = Vec::new();
    let mut parts: Vec<_> = tool_parts(rows).collect();
    parts.reverse();
    for (_, part) in parts {
        let state = &part["state"];
        let input = &state["input"];
        let label = |key: &str| input[key].as_str().map(str::to_owned);
        let shell = state["metadata"]["shellID"]
            .as_str()
            .filter(|shell| shell.starts_with("sh_"));
        let task = if let Some(shell) = shell
            && part["name"] == "shell"
            && input["background"] == true
        {
            OpenCodeTask {
                id: shell.to_owned(),
                label: label("command").unwrap_or_else(|| "Shell".into()),
                kind: "shell".into(),
                status: if running_shells.contains(shell) {
                    TaskStatus::Running
                } else {
                    TaskStatus::Completed
                },
                stoppable: false,
            }
        } else if let Some(child) = subagent_session(text(part, "name"), &state["metadata"], own) {
            let status =
                if active["data"][child]["type"] == "running" || state["status"] == "running" {
                    TaskStatus::Running
                } else if state["status"] == "error" {
                    TaskStatus::Failed
                } else {
                    TaskStatus::Completed
                };
            OpenCodeTask {
                id: child.to_owned(),
                label: label("description")
                    .or_else(|| label("prompt"))
                    .unwrap_or_else(|| "Subagent".into()),
                kind: label("agent")
                    .or_else(|| label("subagent_type"))
                    .unwrap_or_else(|| "subagent".into()),
                status,
                stoppable: status == TaskStatus::Running,
            }
        } else {
            continue;
        };
        match tasks.iter_mut().find(|held| held.id == task.id) {
            Some(held) => *held = task,
            None => tasks.push(task),
        }
    }
    tasks.split_off(tasks.len().saturating_sub(TASKS))
}
