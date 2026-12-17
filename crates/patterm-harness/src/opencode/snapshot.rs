//! What a reader needs to show a session from nothing: its native rows,
//! what waits on the user, the queue, tasks and usage, and the status the
//! stream and the native reads agree on.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::SystemTime;

use hyper::Method;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::activity::{Activity, Native};
use super::requests::PendingRequest;
use super::tasks::{ListedAgent, OpenCodeTask, tasks};
use super::transport::{Cli, component, location};
use super::{
    OpenCodeError, OpenCodeGoal, OpenCodeSession, OpenCodeStatus, Shared, Subagent, goal,
    native_time, rows, subagent_session, text,
};
use crate::lock;

const WINDOW: usize = 200;
const OLDER_PAGE: usize = 50;
// How many subagents a snapshot nests, and how much of each.
const CHILD_SESSIONS: usize = 8;
const CHILD_MESSAGES: usize = 40;
// Cap the one direct child-session listing a snapshot reads.
const LISTED_CHILDREN: usize = 60;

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

// One newest-first page of a session's rows.
pub(super) struct Page {
    rows: Vec<Value>,
    cursor: Value,
}

impl Page {
    // The cursor to the rows before a full page.
    pub(super) fn next(&self, size: usize) -> Option<String> {
        (self.rows.len() >= size)
            .then(|| text(&self.cursor, "next").map(str::to_owned))
            .flatten()
    }

    pub(super) fn oldest_first(mut self) -> Vec<Value> {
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
        let (page, own_permissions, own_forms, active, children, inbox, shells, goal, info) = tokio::join!(
            self.shared.page(&self.cli, &self.id, &window),
            self.get("/permission"),
            self.get("/form"),
            self.native_get("/api/session/active"),
            self.child_requests(),
            // Older daemons without the inbox route simply show no queue.
            self.get("/inbox"),
            self.running_shells(),
            self.read_goal(),
            self.info(),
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

        let (subagents, undelivered, listed) = tokio::join!(
            self.subagent_rows(&page.rows),
            self.settle_tracked(&page.rows, inbox.as_ref().map(rows)),
            self.listed_agents(&page.rows, &active),
        );
        let known = self.direct_known();
        let child_transcripts: Vec<(&str, &[Value])> = subagents
            .iter()
            .map(|nested| (nested.subagent.session_id.as_str(), nested.rows.as_slice()))
            .collect();
        let tasks = tasks(
            &page.rows,
            &self.id,
            &active,
            &shells,
            &listed,
            &known,
            &child_transcripts,
        );
        let usage = self.usage(&page.rows, &info).await;
        let controls_revision = self.controls_revision(&info)?;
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

        let nested_parents: Vec<(String, String)> = tasks
            .iter()
            .filter_map(|task| {
                task.parent_native_id
                    .as_ref()
                    .map(|parent| (task.id.clone(), parent.clone()))
            })
            .collect();
        let mut state = lock(&self.shared.state);
        // Replies go to the session that asked.
        for request in permissions.iter().chain(&forms) {
            state
                .request_owners
                .insert(&request.id, request.session_id.clone());
        }
        for (child, parent) in nested_parents {
            if state.parents.get(&child).is_none() {
                state.parents.insert(&child, Some(parent));
            }
        }
        let session = self.held(&mut state)?;
        // Later tool events carry only the id, and a subagent tool is known
        // by its name.
        for (id, name) in tool_parts(page.rows.iter())
            .filter_map(|(_, part)| Some((part["id"].as_str()?, part["name"].as_str()?)))
        {
            session.tools.insert(id, name.to_owned());
        }
        let mut children: Vec<String> = listed.iter().map(|child| child.id.clone()).collect();
        for child in known.values() {
            if !children.contains(child) {
                children.push(child.clone());
            }
        }
        for task in &tasks {
            if task.native && !children.contains(&task.id) {
                children.push(task.id.clone());
            }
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
            children: &children,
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
            .native_api(Method::POST, "/api/rpc/opencode.goal/get", Some(body))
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

    // Direct child sessions known from live progress, keyed by tool call id.
    fn direct_known(&self) -> HashMap<String, String> {
        let state = lock(&self.shared.state);
        state
            .subagents
            .iter()
            .filter(|(child, _)| {
                state.parents.get(child).and_then(Option::as_deref) == Some(&self.id)
            })
            .map(|(child, subagent)| (subagent.tool_call_id.clone(), child.clone()))
            .collect()
    }

    // Direct child sessions the daemon lists under this session. Parentage is
    // verified from the returned parentID; children without a transcript
    // anchor (commands, Code Mode, automations) are included when active or
    // recent, while older completed history stays out. Deeper children come
    // from already-loaded child transcripts or known parentage, not extra
    // per-child requests.
    async fn listed_agents(&self, window: &[Value], active: &Value) -> Vec<ListedAgent> {
        let cutoff = window.iter().filter_map(session_time).min();
        let route = format!(
            "/api/session?parentID={}&limit=100&order=desc&archived=false",
            component(&self.id)
        );
        let Ok(listing) = self.native_get(&route).await else {
            return Vec::new();
        };
        let mut children: Vec<Value> = rows(&listing)
            .iter()
            .filter(|row| text(row, "parentID") == Some(self.id.as_str()))
            .cloned()
            .collect();
        children.truncate(LISTED_CHILDREN);
        children.reverse();
        let mut listed = Vec::new();
        let mut verified = Vec::new();
        for row in children {
            let Some(id) =
                text(&row, "id").filter(|id| *id != self.id.as_str() && !id.starts_with("sh_"))
            else {
                continue;
            };
            let running = active["data"][id]["type"] == "running";
            let recent =
                cutoff.is_some_and(|cutoff| session_time(&row).is_some_and(|time| time >= cutoff));
            if !running && !recent {
                continue;
            }
            verified.push(id.to_owned());
            // Code Mode titles can be the first line of the prompt; keep the
            // role as the safe label for those children.
            let codemode = row["metadata"]["codemodeAgent"]["childID"].as_str() == Some(id);
            listed.push(ListedAgent {
                id: id.to_owned(),
                parent_id: None,
                title: (!codemode)
                    .then(|| text(&row, "title"))
                    .flatten()
                    .map(str::to_owned),
                agent: text(&row, "agent").map(str::to_owned),
                outcome: text(&row, "outcome").map(str::to_owned),
            });
        }
        if !verified.is_empty() {
            let mut state = lock(&self.shared.state);
            for id in verified {
                state.parents.insert(&id, Some(self.id.clone()));
            }
        }
        listed
    }

    // Recent rows of each subagent session named by a subagent tool in the
    // window, with that tool's call so nesting survives a reload.
    async fn subagent_rows(&self, rows: &[Value]) -> Vec<SubagentRows> {
        // A running subagent tool's stored state can lack the session it
        // started, which only its live progress named.
        let known = self.direct_known();
        // Rows arrive newest first; walking them oldest first keeps the
        // newest subagents.
        let mut found: Vec<Subagent> = Vec::new();
        for (message, part) in tool_parts(rows.iter().rev()) {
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
    pub(super) async fn page(
        &self,
        cli: &Cli,
        session: &str,
        query: &str,
    ) -> Result<Page, OpenCodeError> {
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

// Each assistant message's tool parts in order, with the message and its
// content index (the same index the transcript uses for row ids).
pub(super) fn tool_parts_indexed<'a>(
    rows: impl Iterator<Item = &'a Value>,
) -> impl Iterator<Item = (&'a Value, usize, &'a Value)> {
    rows.filter(|message| message["type"] == "assistant")
        .flat_map(|message| {
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter(|(_, part)| part["type"] == "tool")
                .map(move |(index, part)| (message, index, part))
        })
}

// Each assistant message's tool parts in order, with the message.
pub(super) fn tool_parts<'a>(
    rows: impl Iterator<Item = &'a Value>,
) -> impl Iterator<Item = (&'a Value, &'a Value)> {
    tool_parts_indexed(rows).map(|(message, _, part)| (message, part))
}

fn session_time(row: &Value) -> Option<SystemTime> {
    native_time(row["time"].get("created")).or_else(|| native_time(row["time"].get("updated")))
}
