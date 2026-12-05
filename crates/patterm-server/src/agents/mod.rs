//! Integrated agents on the server: launching them on the harness hosts,
//! following each session's events, and what the rest of Patterm reads of
//! them (TypeScript `IntegratedAgentService`).
//!
//! The harness hosts own the conversations; this service keeps the agent's
//! process row in step with them (activity, what it asks, its tasks and
//! goal), forwards their revisioned events to subscribed browsers, and sends
//! them commands. Revisions order everything: a snapshot read never
//! overwrites a status a later event set.

pub mod asking;
pub mod compaction;
pub mod context;
pub mod delivery;
pub mod files;
pub mod finished;
pub mod hibernation;
pub mod launch;
pub mod new_session;
pub mod opencode;
pub mod prompts;
pub mod requests;
pub mod restart;
pub mod resume;
pub mod socket;
pub mod start;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use laravel::db;
use laravel::http::StatusCode;
use patterm_protocol::agents::ConversationEvents;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::conversation::{Change, DeliveryStatus, Event, Snapshot, TaskStatus};
use patterm_protocol::harness_host::{Command, SessionInfo, Subscribed};
use patterm_protocol::socket::ServerEvent;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::conversations::archive;
use crate::database::{APP, APP_READ};
use crate::events::{ActivityChanged, DataChanged, PendingChanged};
use crate::harness::{Harnesses, Update};
use crate::hosts::{Frame, HostError};
use crate::mcp::permissions::Approvals;
use crate::socket::Sockets;
use crate::time::now_iso;
/// One live session the server follows.
#[derive(Debug, Clone)]
struct Followed {
    process_id: String,
    harness: String,
    /// The epoch the events belong to, from the last subscription.
    epoch: String,
    /// The last revision whose status reached the process row, so an older
    /// snapshot never overwrites it.
    status_revision: u64,
}

/// The app's Integrated agents. One instance, from the container.
#[derive(Debug, Default)]
pub struct Agents {
    /// Followed sessions, by the server's session ID.
    sessions: Mutex<HashMap<String, Followed>>,
    /// Session IDs by process ID.
    processes: Mutex<HashMap<String, String>>,
    ledger: prompts::Ledger,
    /// Processes whose current turn came from a prompt that leaves the
    /// owner's other requests open, such as a browser handback. Set before
    /// the prompt reaches the harness, so a status it streams first keeps
    /// them too; dropped when the turn ends, as TS's `preservedAttention`.
    preserved_attention: Mutex<HashSet<String>>,
    hibernation: hibernation::State,
}

impl Agents {
    /// Reads the hosts' frames until the server stops. Run once, at start.
    pub async fn run(self: Arc<Self>, mut frames: mpsc::Receiver<Frame>) {
        let Ok(harnesses) = laravel::resolve::<Harnesses>().await else {
            tracing::error!("the harness host client is missing");
            return;
        };
        while let Some(frame) = frames.recv().await {
            let Some(update) = harnesses.accept(&frame) else {
                continue;
            };
            let result = match update {
                Update::Events { session_id, events } => self.events(&session_id, events).await,
                Update::Resync { session_id } => {
                    if let Some(process_id) = self.process_of(&session_id) {
                        crate::notifications::triage::resync(&process_id);
                    }
                    self.follow(&session_id).await
                }
                Update::Realtime {
                    session_id,
                    method,
                    params,
                } => crate::bots::realtime(&session_id, method, params).await,
                Update::Session(info) => self.session_changed(info).await,
            };
            if let Err(error) = result {
                tracing::warn!(%error, "an agent update could not be applied");
            }
        }
    }

    /// Follows the sessions the hosts still hold after a restart, keeps
    /// hibernated agents hibernated, and ends the agents whose sessions are
    /// gone.
    pub async fn reconcile(self: &Arc<Self>, held: Vec<SessionInfo>) -> laravel::Result<()> {
        #[derive(db::FromRow)]
        struct Row {
            session_id: String,
            process_id: String,
            harness: String,
            hibernated: i64,
        }
        let live: Vec<Row> = db::connection(APP_READ)?
            .query(
                "select sessions.id as session_id, sessions.process_id, sessions.harness,
                   json_extract(sessions.runtime_state, '$.hibernatedAt') is not null as hibernated
                 from sessions
                 join processes on processes.id = sessions.process_id
                 where sessions.exited_at is null and processes.status = 'running'
                   and processes.kind = 'agent' and sessions.interface_mode = 'integrated'",
            )
            .select_as::<Row>()
            .await?;
        let held: HashMap<String, SessionInfo> = held
            .into_iter()
            .map(|info| (info.session_id.clone(), info))
            .collect();
        for row in live {
            match held.get(&row.session_id) {
                Some(info) if !info.ended => {
                    launch::record_reattached_instructions(info).await?;
                    // A hibernate whose stop never finished: it runs.
                    if row.hibernated != 0 {
                        hibernation::clear_hibernated(&row.session_id).await?;
                    }
                    if let Err(error) = self.track(&row.session_id).await {
                        tracing::warn!(%error, session = %row.session_id, "a live agent could not be followed");
                    }
                }
                Some(info) => self.session_changed(info.clone()).await?,
                None if row.hibernated != 0 => {
                    self.restore_hibernated(&row.session_id, &row.process_id, &row.harness);
                }
                None => {
                    // The host and its native process are gone; the agent can
                    // be resumed from its conversation.
                    self.exited(&row.session_id, &row.process_id, "exited", None)
                        .await?;
                }
            }
        }
        Ok(())
    }

    /// Starts following a session the server just launched or found.
    pub async fn track(self: &Arc<Self>, session_id: &str) -> laravel::Result<()> {
        #[derive(db::FromRow)]
        struct Row {
            process_id: String,
            harness: String,
        }
        let row: Row = db::connection(APP_READ)?
            .query("select process_id, harness from sessions where id = ?")
            .bind(session_id)
            .select_one_as::<Row>()
            .await?
            .ok_or_else(|| not_found(session_id))?;
        // A new conversation in the process holds none of its memory yet.
        forget_memory(&row.process_id).await;
        lock(&self.processes).insert(row.process_id.clone(), session_id.to_owned());
        lock(&self.sessions).insert(
            session_id.to_owned(),
            Followed {
                process_id: row.process_id,
                harness: row.harness,
                epoch: String::new(),
                status_revision: 0,
            },
        );
        self.follow(session_id).await
    }

    /// Subscribes to a session's events from a fresh snapshot.
    async fn follow(&self, session_id: &str) -> laravel::Result<()> {
        let harnesses = laravel::resolve::<Harnesses>().await?;
        let (subscribed, early) = harnesses.subscribe(session_id).await.map_err(host_error)?;
        let Some(process_id) = self.process_of(session_id) else {
            return Ok(());
        };
        if let Some(followed) = lock(&self.sessions).get_mut(session_id) {
            followed.epoch = subscribed.epoch.clone();
        }
        // Browsers drop what they hold and read the conversation again.
        if let Ok(sockets) = laravel::resolve::<Sockets>().await {
            sockets.send_to_subscribers(
                &process_id,
                &ServerEvent::ConversationEvents(ConversationEvents {
                    process_id: process_id.clone(),
                    epoch: subscribed.epoch.clone(),
                    resync: true,
                    events: Vec::new(),
                }),
            );
        }
        self.mark_snapshot(&process_id, session_id, &subscribed.snapshot)
            .await?;
        // Failures from before this subscription, such as at launch. A
        // replay never raises a notice the agent already had, read or not,
        // and a notice that fails never stops the agent being followed.
        for failure in &subscribed.snapshot.mcp_failures {
            if let Err(error) = crate::mcp::external::delivery::codex_failed(
                &process_id,
                &failure.server,
                &failure.error,
                true,
            )
            .await
            {
                tracing::warn!(process = %process_id, %error, "an MCP start-up notice failed");
            }
        }
        if !early.is_empty() {
            self.forward(&process_id, &subscribed.epoch, &early).await;
            self.apply(session_id, &process_id, &early).await?;
        }
        Ok(())
    }

    async fn events(&self, session_id: &str, events: Vec<Event>) -> laravel::Result<()> {
        let Some(process_id) = self.process_of(session_id) else {
            return Ok(());
        };
        let epoch = lock(&self.sessions)
            .get(session_id)
            .map(|followed| followed.epoch.clone())
            .unwrap_or_default();
        self.forward(&process_id, &epoch, &events).await;
        self.apply(session_id, &process_id, &events).await
    }

    /// Sends events to the browsers that show the conversation.
    async fn forward(&self, process_id: &str, epoch: &str, events: &[Event]) {
        let Ok(sockets) = laravel::resolve::<Sockets>().await else {
            return;
        };
        if !sockets.subscribed(process_id) {
            return;
        }
        sockets.send_to_subscribers(
            process_id,
            &ServerEvent::ConversationEvents(ConversationEvents {
                process_id: process_id.to_owned(),
                epoch: epoch.to_owned(),
                resync: false,
                events: events.to_vec(),
            }),
        );
    }

    /// What the process row shows of the events.
    async fn apply(
        &self,
        session_id: &str,
        process_id: &str,
        events: &[Event],
    ) -> laravel::Result<()> {
        let mut reread = false;
        for event in events {
            crate::notifications::triage::observe(process_id, &event.change);
            match &event.change {
                Change::Status { status, .. } => {
                    if let Some(followed) = lock(&self.sessions).get_mut(session_id) {
                        followed.status_revision = event.revision;
                    }
                    if *status != DeliveryStatus::Unknown {
                        // A code-mode call waiting on Patterm's approval keeps
                        // the turn open while the harness reports it working.
                        let gated =
                            matches!(status, DeliveryStatus::Working | DeliveryStatus::Idle)
                                && !self.approvals(process_id).await.is_empty();
                        let now = if gated {
                            "permission"
                        } else {
                            activity(*status)
                        };
                        self.mark_activity(process_id, now, false).await?;
                    }
                    // A held prompt waits for a turn that takes no input;
                    // every status retries it, and a busy agent keeps it.
                    self.flush_held(process_id, false);
                    // Waiting on the user: what it asks is in the snapshot.
                    if matches!(
                        status,
                        DeliveryStatus::Permission | DeliveryStatus::Question
                    ) || matches!(status, DeliveryStatus::Idle | DeliveryStatus::Error)
                    {
                        reread = true;
                    }
                }
                Change::Pending => reread = true,
                Change::Reconnecting => {
                    compaction::signal(process_id, compaction::Signal::Disconnected).await;
                    reread = true;
                }
                Change::Tasks {
                    background_tasks: Some(count),
                } => self.mark_background_tasks(process_id, *count).await?,
                Change::Tasks { .. } => reread = true,
                Change::TurnBoundary => {
                    crate::notifications::activity::turn_boundary(process_id, None).await?;
                }
                Change::McpFailed { server, error } => {
                    crate::mcp::external::delivery::codex_failed(process_id, server, error, false)
                        .await?;
                }
                Change::Replace { .. } | Change::Append { .. } | Change::Error { .. } => {}
            }
        }
        if reread {
            let harnesses = laravel::resolve::<Harnesses>().await?;
            match harnesses.snapshot(session_id).await {
                Ok(subscribed) => {
                    self.mark_snapshot(process_id, session_id, &subscribed.snapshot)
                        .await?;
                }
                Err(error) => {
                    tracing::debug!(%error, session = session_id, "an agent's snapshot could not be read");
                }
            }
        }
        Ok(())
    }

    /// Activity, tasks, goal and what it asks, from a snapshot. A status a
    /// newer event set wins.
    async fn mark_snapshot(
        &self,
        process_id: &str,
        session_id: &str,
        snapshot: &Snapshot,
    ) -> laravel::Result<()> {
        let native = snapshot;
        let mut snapshot = snapshot.clone();
        self.with_approvals(process_id, &mut snapshot).await;
        let snapshot = &snapshot;
        let newer = lock(&self.sessions)
            .get(session_id)
            .is_some_and(|followed| followed.status_revision > snapshot.revision);
        if !newer && snapshot.status != DeliveryStatus::Unknown {
            self.mark_activity(process_id, activity(snapshot.status), true)
                .await?;
        }
        let running = snapshot
            .tasks
            .iter()
            .filter(|task| matches!(task.status, TaskStatus::Running | TaskStatus::Pending))
            .count();
        self.mark_background_tasks(process_id, u32::try_from(running).unwrap_or(u32::MAX))
            .await?;
        let goal = snapshot
            .goal
            .as_ref()
            .filter(|goal| {
                !matches!(
                    goal.status,
                    patterm_protocol::conversation::GoalStatus::Complete
                )
            })
            .map(|goal| serde_json::to_value(goal.status).ok())
            .and_then(|value| value.and_then(|value| value.as_str().map(str::to_owned)));
        self.mark_goal(process_id, goal.as_deref()).await?;
        self.mark_asking(process_id, asking::pending_ask(snapshot).as_deref())
            .await?;
        self.record_snapshot_limits(session_id, native).await;
        self.pending_changed(process_id, native).await
    }

    /// Records the quota windows a live snapshot carries, under the session's
    /// harness, so the usage dashboard sees them beside imported observations.
    /// Every snapshot repeats its session's latest windows; the usage store
    /// keeps only a newer observation.
    async fn record_snapshot_limits(&self, session_id: &str, snapshot: &Snapshot) {
        let Some(limits) = snapshot
            .usage
            .as_ref()
            .map(|usage| &usage.limits)
            .filter(|limits| !limits.is_empty())
        else {
            return;
        };
        let Some(harness) = lock(&self.sessions)
            .get(session_id)
            .map(|followed| followed.harness.clone())
        else {
            return;
        };
        let Ok(limits) = serde_json::to_value(limits) else {
            return;
        };
        let Ok(usage) = laravel::resolve::<crate::usage::Usage>().await else {
            return;
        };
        if let Err(error) = usage.record_limits(&harness, &limits).await {
            tracing::warn!(%error, harness, "an agent's live quota windows could not be recorded");
        }
    }

    /// What the agent waits on, for a subagent's parent: the harness's own
    /// requests and Patterm's approvals, as the TypeScript observer routed
    /// them.
    async fn pending_changed(&self, process_id: &str, native: &Snapshot) -> laravel::Result<()> {
        let mut permissions = native.permissions.clone();
        permissions.extend(self.approvals(process_id).await);
        PendingChanged {
            process_id: process_id.to_owned(),
            permissions,
            questions: native.questions.clone(),
            forms: native.forms.clone(),
        }
        .dispatch()
        .await
    }

    /// Writes the agent's activity; moving off a prompt drops what it asked.
    async fn mark_activity(
        &self,
        process_id: &str,
        activity: &str,
        snapshot: bool,
    ) -> laravel::Result<()> {
        self.set_activity(process_id, activity, snapshot, false)
            .await
    }

    pub(crate) async fn set_activity(
        &self,
        process_id: &str,
        activity: &str,
        snapshot: bool,
        preserve_attention: bool,
    ) -> laravel::Result<()> {
        let previous: Option<String> = db::connection(APP_READ)?
            .query("select activity from processes where id = ? and status = 'running' and activity != ?")
            .bind(process_id)
            .bind(activity)
            .scalar()
            .await?;
        let Some(previous) = previous else {
            return Ok(());
        };
        let preserve_attention = {
            let mut preserved = lock(&self.preserved_attention);
            let preserve = preserve_attention || preserved.contains(process_id);
            if matches!(activity, "idle" | "error") {
                preserved.remove(process_id);
            }
            preserve
        };
        let changed = db::connection(APP)?
            .query(
                "update processes set activity = ?, updated_at = ?,
                   asking = case when ? in ('permission', 'question') then asking else null end
                 where id = ? and status = 'running' and activity != ?",
            )
            .bind(activity)
            .bind(now_iso())
            .bind(activity)
            .bind(process_id)
            .bind(activity)
            .statement()
            .await?;
        if changed.rows_affected() == 0 {
            return Ok(());
        }
        changed_topics(&[ChangeTopic::Workbench]).await?;
        ActivityChanged {
            process_id: process_id.to_owned(),
            previous,
            activity: activity.to_owned(),
            snapshot,
            preserve_attention,
        }
        .dispatch()
        .await
    }

    /// Background tasks only change how rows look; they don't touch
    /// `updated_at`, which idle timers read.
    async fn mark_background_tasks(&self, process_id: &str, count: u32) -> laravel::Result<()> {
        let changed = db::connection(APP)?
            .query(
                "update processes set background_tasks = ?
                 where id = ? and status = 'running' and background_tasks != ?",
            )
            .bind(i64::from(count))
            .bind(process_id)
            .bind(i64::from(count))
            .statement()
            .await?;
        if changed.rows_affected() > 0 {
            changed_topics(&[ChangeTopic::Workbench]).await?;
        }
        Ok(())
    }

    async fn mark_goal(&self, process_id: &str, value: Option<&str>) -> laravel::Result<()> {
        let changed = db::connection(APP)?
            .query(
                "update processes set goal_status = ? where id = ? and status = 'running' and goal_status is not ?",
            )
            .bind(value)
            .bind(process_id)
            .bind(value)
            .statement()
            .await?;
        if changed.rows_affected() > 0 {
            changed_topics(&[ChangeTopic::Workbench]).await?;
        }
        Ok(())
    }

    /// What a waiting agent asks, for its list row. A read that lands after
    /// the answer moved the agent on writes nothing.
    async fn mark_asking(&self, process_id: &str, asking: Option<&str>) -> laravel::Result<()> {
        let changed = db::connection(APP)?
            .query(
                "update processes set asking = ? where id = ? and status = 'running' and asking is not ?
                   and (? is null or activity in ('permission', 'question'))",
            )
            .bind(asking)
            .bind(process_id)
            .bind(asking)
            .bind(asking)
            .statement()
            .await?;
        if changed.rows_affected() > 0 {
            changed_topics(&[ChangeTopic::Workbench]).await?;
        }
        Ok(())
    }

    /// A session ended or failed by itself.
    async fn session_changed(&self, info: SessionInfo) -> laravel::Result<()> {
        if let Some(saved) = &info.saved {
            launch::save_settings(&info.session_id, saved).await?;
        }
        if !info.ended && info.failure.is_none() {
            return Ok(());
        }
        let process_id: Option<String> = match self.process_of(&info.session_id) {
            Some(process_id) => Some(process_id),
            None => {
                db::connection(APP_READ)?
                    .query("select process_id from sessions where id = ?")
                    .bind(&info.session_id)
                    .scalar()
                    .await?
            }
        };
        let Some(process_id) = process_id else {
            return Ok(());
        };
        self.exited(
            &info.session_id,
            &process_id,
            "exited",
            info.failure.as_deref(),
        )
        .await
    }

    /// Marks an agent whose CLI ended. Its conversation stays resumable.
    async fn exited(
        &self,
        session_id: &str,
        process_id: &str,
        status: &str,
        failure: Option<&str>,
    ) -> laravel::Result<()> {
        self.forget(session_id);
        forget_memory(process_id).await;
        // An ended CLI can't work its todos; reconciliation would drop
        // these leases at the next start anyway.
        if let Err(error) = crate::context::todos::release_process_leases(process_id).await {
            tracing::debug!(%error, "an ended agent's todo leases could not be released");
        }
        if let Ok(approvals) = laravel::resolve::<Approvals>().await {
            approvals.cancel_for(process_id);
        }
        if let Ok(requests) = laravel::resolve::<requests::ParentRequests>().await
            && let Err(error) = requests.clear(process_id).await
        {
            tracing::debug!(%error, "an agent's routed requests could not be cleared");
        }
        let launched = launch::Launched {
            session_id: session_id.to_owned(),
            process_id: process_id.to_owned(),
            harness: String::new(),
            name: String::new(),
        };
        launch::ended(
            &launched,
            if failure.is_some() { "failed" } else { status },
            failure,
        )
        .await
    }

    fn forget(&self, session_id: &str) {
        if let Some(followed) = lock(&self.sessions).remove(session_id) {
            lock(&self.processes).remove(&followed.process_id);
            lock(&self.preserved_attention).remove(&followed.process_id);
            crate::notifications::triage::forget(&followed.process_id);
            self.forget_hibernation(&followed.process_id);
        }
    }

    /// The live session behind an agent process.
    pub fn session_of(&self, process_id: &str) -> Option<String> {
        lock(&self.processes).get(process_id).cloned()
    }

    /// The epoch of the events last forwarded for an agent.
    pub(crate) fn epoch_of(&self, process_id: &str) -> Option<String> {
        let session_id = self.session_of(process_id)?;
        lock(&self.sessions)
            .get(&session_id)
            .map(|followed| followed.epoch.clone())
    }

    fn process_of(&self, session_id: &str) -> Option<String> {
        lock(&self.sessions)
            .get(session_id)
            .map(|followed| followed.process_id.clone())
    }

    pub fn harness_of(&self, process_id: &str) -> Option<String> {
        let session_id = self.session_of(process_id)?;
        lock(&self.sessions)
            .get(&session_id)
            .map(|followed| followed.harness.clone())
    }

    /// The live session behind a process, or why there's none.
    pub fn live(&self, process_id: &str) -> laravel::Result<String> {
        self.session_of(process_id).ok_or_else(|| {
            laravel::abort_with(
                StatusCode::CONFLICT,
                format!("process {process_id} is not a running Integrated agent"),
            )
        })
    }

    /// The conversation as its host holds it now. A hibernated agent's is
    /// what it was when it hibernated; reading it doesn't wake it.
    pub async fn snapshot(&self, process_id: &str) -> laravel::Result<Subscribed> {
        let session_id = self.live(process_id)?;
        if let Some(hibernated) = self.hibernated_snapshot(process_id) {
            return Ok(hibernated);
        }
        // Reading a conversation counts as using the agent, as in TS.
        self.touch(process_id);
        laravel::resolve::<Harnesses>()
            .await?
            .snapshot(&session_id)
            .await
            .map_err(host_error)
    }

    /// The conversation as its host holds it now, with an imported archive
    /// when the runtime cannot read back its own older turns.
    pub async fn conversation_snapshot(&self, process_id: &str) -> laravel::Result<Subscribed> {
        let mut subscribed = self.snapshot(process_id).await?;
        if !self.is_hibernated(process_id) {
            self.add_archive_fallback(process_id, &mut subscribed.snapshot)
                .await?;
        }
        Ok(subscribed)
    }

    /// Claude always reaches its imported archive; Codex only when its own
    /// projection says its history is unavailable. The cursor starts at the
    /// earliest live row, or the session start when the host has no times.
    async fn add_archive_fallback(
        &self,
        process_id: &str,
        snapshot: &mut Snapshot,
    ) -> laravel::Result<()> {
        let Some(session_id) = self.session_of(process_id) else {
            return Ok(());
        };
        let Some(harness) = self.harness_of(process_id) else {
            return Ok(());
        };
        match archive::Fallback::of(&harness) {
            archive::Fallback::Never => return Ok(()),
            archive::Fallback::WhenUnavailable if snapshot.history_unavailable != Some(true) => {
                return Ok(());
            }
            _ => {}
        }
        let row: Option<(String, Option<String>, String)> = db::connection(APP_READ)?
            .query("select project_id, resume_id, started_at from sessions where id = ?")
            .bind(&session_id)
            .select_one_as::<(String, Option<String>, String)>()
            .await?;
        let Some((project_id, Some(resume_id), started_at)) = row else {
            return Ok(());
        };
        let history = laravel::resolve::<crate::history::HistoryService>()
            .await
            .ok()
            .and_then(|service| service.get().ok())
            .map(|running| running.history.clone());
        let Some(history) = history else {
            return Ok(());
        };
        let before = archive::boundary(snapshot, &started_at);
        let count = archive::count(&history, &harness, &resume_id, &project_id, &before).await?;
        if count == 0 {
            return Ok(());
        }
        let page = archive::read(
            &history,
            &harness,
            &resume_id,
            &project_id,
            &before,
            count,
            None,
        )
        .await?;
        let Some(opened) = page.opened else {
            return Ok(());
        };
        snapshot.history_cursor = Some(opened);
        snapshot.history_unavailable = Some(false);
        Ok(())
    }

    pub async fn older(
        &self,
        process_id: &str,
        cursor: &str,
    ) -> laravel::Result<patterm_protocol::conversation::OlderPage> {
        let session_id = self.live(process_id)?;
        if cursor.starts_with(archive::PREFIX) {
            return self.archive_older(process_id, &session_id, cursor).await;
        }
        if let Some(page) = self.hibernated_older(process_id) {
            return Ok(page);
        }
        laravel::resolve::<Harnesses>()
            .await?
            .older(&session_id, cursor)
            .await
            .map_err(host_error)
    }

    async fn archive_older(
        &self,
        process_id: &str,
        session_id: &str,
        cursor: &str,
    ) -> laravel::Result<patterm_protocol::conversation::OlderPage> {
        let empty = || patterm_protocol::conversation::OlderPage {
            messages: Vec::new(),
            cursor: None,
            archived_messages: Vec::new(),
        };
        let Some(harness) = self.harness_of(process_id) else {
            return Ok(empty());
        };
        let row: Option<(String, Option<String>)> = db::connection(APP_READ)?
            .query("select project_id, resume_id from sessions where id = ?")
            .bind(session_id)
            .select_one_as::<(String, Option<String>)>()
            .await?;
        let Some((project_id, Some(resume_id))) = row else {
            return Ok(empty());
        };
        let history = laravel::resolve::<crate::history::HistoryService>()
            .await
            .ok()
            .and_then(|service| service.get().ok())
            .map(|running| running.history.clone());
        let Some(history) = history else {
            return Ok(empty());
        };
        let position = archive::decode(cursor)?;
        let page = archive::read(
            &history,
            &harness,
            &resume_id,
            &project_id,
            &position.before,
            position.end,
            Some(&position.anchor),
        )
        .await?;
        Ok(patterm_protocol::conversation::OlderPage {
            messages: Vec::new(),
            cursor: page.older,
            archived_messages: archive::values(&page.messages)?,
        })
    }

    /// One driver call on a live agent. A hibernated agent wakes for it,
    /// except to be interrupted, which it can't be, or for reads (a title,
    /// a delivery, a task's output), which find nothing until it wakes.
    pub async fn command(&self, process_id: &str, command: Command) -> laravel::Result<Value> {
        let session_id = self.live(process_id)?;
        if matches!(
            command,
            Command::Interrupt
                | Command::Title { .. }
                | Command::Delivery { .. }
                | Command::TaskOutput { .. }
        ) && self.is_hibernated(process_id)
        {
            return Ok(Value::Null);
        }
        self.ensure_awake(process_id).await?;
        laravel::resolve::<Harnesses>()
            .await?
            .command(&session_id, command)
            .await
            .map_err(host_error)
    }

    /// Patterm's own approvals waiting in an agent's conversation.
    async fn approvals(&self, process_id: &str) -> Vec<patterm_protocol::conversation::Permission> {
        match laravel::resolve::<Approvals>().await {
            Ok(approvals) => approvals.pending_for(process_id),
            Err(_) => Vec::new(),
        }
    }

    /// Shows Patterm's approvals among the harness's permissions. They're
    /// what the agent waits on while the harness reports it working.
    pub(crate) async fn with_approvals(&self, process_id: &str, snapshot: &mut Snapshot) {
        let approvals = self.approvals(process_id).await;
        if approvals.is_empty() {
            return;
        }
        if matches!(
            snapshot.status,
            DeliveryStatus::Working | DeliveryStatus::Idle
        ) {
            snapshot.status = DeliveryStatus::Permission;
        }
        snapshot.permissions.extend(approvals);
    }

    /// An approval was asked for or answered. An answered one resumes the
    /// call, as a native one does: the agent works again, and its next
    /// approval is a new prompt with its own notice.
    pub async fn approvals_changed(&self, process_id: &str) {
        let approvals = self.approvals(process_id).await;
        let marked = match approvals.first() {
            Some(first) => {
                let ask = asking::permission_ask(first);
                match self.mark_activity(process_id, "permission", false).await {
                    Ok(()) => self.mark_asking(process_id, Some(&ask)).await,
                    Err(error) => Err(error),
                }
            }
            None => {
                let current: Option<String> = match db::connection(APP_READ) {
                    Ok(connection) => connection
                        .query("select activity from processes where id = ?")
                        .bind(process_id)
                        .scalar()
                        .await
                        .unwrap_or(None),
                    Err(_) => None,
                };
                if current.as_deref() == Some("permission") {
                    self.mark_activity(process_id, "working", false).await
                } else {
                    Ok(())
                }
            }
        };
        if let Err(error) = marked {
            tracing::debug!(%error, process = process_id, "an agent's approvals could not be marked");
        }
        // A subagent's parent hears of them beside the harness's requests.
        if requests::ParentRequests::handles(process_id)
            .await
            .unwrap_or(false)
            && let Ok(subscribed) = self.snapshot(process_id).await
            && let Err(error) = self.pending_changed(process_id, &subscribed.snapshot).await
        {
            tracing::debug!(%error, process = process_id, "a subagent's approvals could not be routed");
        }
        self.resync(process_id).await;
    }

    /// Stops an agent's CLI and marks it `stopped`; the conversation stays
    /// resumable. A host that refuses to stop leaves the agent running. An
    /// agent with no live session only has its rows ended.
    pub async fn stop(&self, process_id: &str) -> laravel::Result<()> {
        // A hibernated agent has no CLI to stop. This waits for a hibernate
        // or wake in flight, so the two never cross.
        if let Some(session_id) = self.end_hibernation(process_id).await? {
            return self.exited(&session_id, process_id, "stopped", None).await;
        }
        if let Some(session_id) = self.session_of(process_id) {
            laravel::resolve::<Harnesses>()
                .await?
                .stop(&session_id)
                .await
                .map_err(host_error)?;
            return self.exited(&session_id, process_id, "stopped", None).await;
        }
        let session_id: Option<String> = db::connection(APP_READ)?
            .query(
                "select id from sessions where process_id = ?
                 order by exited_at is null desc, started_at desc limit 1",
            )
            .bind(process_id)
            .scalar()
            .await?;
        let Some(session_id) = session_id else {
            return Ok(());
        };
        self.exited(&session_id, process_id, "stopped", None)
            .await?;
        // End the rows first: a launch that installs its route after this
        // stop will see the ended session when it starts following.
        match laravel::resolve::<Harnesses>()
            .await?
            .stop(&session_id)
            .await
        {
            Ok(()) => self.forget(&session_id),
            Err(error) => {
                tracing::debug!(%error, process = process_id, "the unfollowed agent could not be stopped");
            }
        }
        Ok(())
    }

    /// Stops an agent's CLI if a host still holds it, as when closing an
    /// agent already marked ended.
    pub async fn stop_if_live(&self, process_id: &str) -> laravel::Result<()> {
        match self.session_of(process_id) {
            Some(_) => self.stop(process_id).await,
            None => Ok(()),
        }
    }
}

/// Process activity, in the TypeScript vocabulary.
fn activity(status: DeliveryStatus) -> &'static str {
    match status {
        DeliveryStatus::Working => "working",
        DeliveryStatus::Idle => "idle",
        DeliveryStatus::Error => "error",
        DeliveryStatus::Permission => "permission",
        DeliveryStatus::Question => "question",
        DeliveryStatus::Unknown => "unknown",
    }
}

pub(crate) async fn changed(topics: &[ChangeTopic]) -> laravel::Result<()> {
    changed_topics(topics).await
}

async fn changed_topics(topics: &[ChangeTopic]) -> laravel::Result<()> {
    DataChanged {
        topics: topics.to_vec(),
    }
    .dispatch()
    .await
}

/// A host's refusal is the caller's to see, in the harness's own words,
/// which are written for people. A transport failure is the server's: the
/// caller gets what to do next, and only the kind of failure is logged,
/// since a protocol error can quote what the host sent.
pub(crate) fn host_error(error: HostError) -> laravel::Error {
    let (kind, message) = match error {
        HostError::Refused(message) | HostError::StartRefused { message, .. } => {
            return laravel::abort_with(StatusCode::CONFLICT, message);
        }
        HostError::Timeout(_) => (
            "timeout",
            "The agent's host didn't answer in time. Try again, or restart the agent if it keeps happening",
        ),
        HostError::ConnectionLost => (
            "connection lost",
            "The connection to the agent's host was lost and the request wasn't retried. Check the agent before trying again",
        ),
        HostError::Io(_) => ("I/O", HOST_UNAVAILABLE),
        HostError::Encode(_) => ("encode", HOST_UNAVAILABLE),
        HostError::Protocol(_) => ("protocol", HOST_UNAVAILABLE),
        HostError::Setup(_) => ("setup", HOST_UNAVAILABLE),
    };
    tracing::warn!(kind, "an agent host request failed");
    laravel::abort_with(StatusCode::BAD_GATEWAY, message)
}

const HOST_UNAVAILABLE: &str = "The agent's host is unavailable. Try again shortly";

fn not_found(session_id: &str) -> laravel::Error {
    laravel::abort_with(
        StatusCode::NOT_FOUND,
        format!("unknown session: {session_id}"),
    )
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Forgets what memory an agent process was sent, so its next update is
/// whole.
async fn forget_memory(process_id: &str) {
    if let Ok(push) = laravel::resolve::<crate::memory::push::MemoryPush>().await {
        push.forget(process_id);
    }
}
