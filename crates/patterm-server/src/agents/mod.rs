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
pub mod handoff;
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
mod sync;
pub(crate) use sync::{PeerWindow, rebuild as rebuild_peer_window};

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use axum::http::StatusCode;
use patterm_protocol::agents::ConversationEvents;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::conversation::{Change, DeliveryStatus, Event, Snapshot, Task, TaskStatus};
use patterm_protocol::harness_host::{Command, PermissionReply, SessionInfo, Subscribed};
use patterm_protocol::socket::ServerEvent;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::app::App;
use crate::conversations::archive;
use crate::error::{AppError, AppResult};
use crate::events::{self, ActivityChanged, PendingChanged};
use crate::harness::{Incoming, Update};
use crate::hosts::HostError;
use crate::mcp::permissions::Approvals;
use crate::time::now_iso;
use crate::util::lock;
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
    /// Sanitised native children last seen in a snapshot.
    native_agents: Vec<Task>,
    /// The last task revision applied or invalidated, so a late read never
    /// puts back an older family.
    task_revision: u64,
}

/// The app's Integrated agents. One instance, from the container.
#[derive(Debug, Default)]
pub struct Agents {
    receipts: sync::Receipts,
    /// Receipts for the windows paired hosts last received.
    peer_receipts: sync::Receipts,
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
    pub async fn run(app: App, mut frames: mpsc::Receiver<impl Into<Incoming>>) {
        while let Some(frame) = frames.recv().await {
            let update = match frame.into() {
                Incoming::Frame(frame) => app.harnesses.accept(&frame),
                Incoming::Disconnected(generation) => {
                    let app = app.clone();
                    tokio::spawn(async move {
                        app.harnesses.recover(&app.supervisor, generation).await;
                    });
                    None
                }
                Incoming::Resume(connection, sessions) => {
                    // Serialise snapshots on this socket only. Retry failed
                    // reads after the rest, never the command that lost its reply.
                    let app = app.clone();
                    tokio::spawn(async move {
                        let mut pending = sessions;
                        let mut delay = std::time::Duration::from_millis(500);
                        while !pending.is_empty() {
                            let mut retry = Vec::new();
                            for info in pending {
                                let id = &info.session_id;
                                let Some(process) = app.agents.process_of(id) else {
                                    continue;
                                };
                                if !app.harnesses.still_serves(id, &connection).await {
                                    continue;
                                }
                                if info.ended || info.failure.is_some() {
                                    if let Err(error) = app.agents.session_changed(&app, info).await
                                    {
                                        tracing::warn!(%error, "could not reconcile ended session");
                                    }
                                    continue;
                                }
                                crate::notifications::triage::resync(&process);
                                if let Err(error) = app.agents.follow(&app, id).await {
                                    tracing::warn!(%error, "could not renew harness subscription");
                                    retry.push(info);
                                }
                            }
                            if retry.is_empty() {
                                break;
                            }
                            pending = retry;
                            tokio::time::sleep(delay).await;
                            delay = (delay * 2).min(std::time::Duration::from_secs(10));
                        }
                    });
                    None
                }
                Incoming::Missing(session_id) => {
                    if let Some(process_id) = app.agents.process_of(&session_id)
                        && !app.agents.is_hibernated(&process_id)
                        && let Err(error) = app
                            .agents
                            .exited(&app, &session_id, &process_id, "exited", None)
                            .await
                    {
                        tracing::warn!(%error, "could not reconcile a missing session");
                    }
                    None
                }
            };
            let Some(update) = update else { continue };
            let result = match update {
                Update::Events { session_id, events } => {
                    app.agents.events(&app, &session_id, events).await
                }
                Update::Resync { session_id } => {
                    if let Some(process_id) = app.agents.process_of(&session_id) {
                        crate::notifications::triage::resync(&process_id);
                    }
                    app.agents.follow(&app, &session_id).await
                }
                Update::Realtime {
                    session_id,
                    method,
                    params,
                } => crate::bots::realtime(&app, &session_id, method, params).await,
                Update::Session(info) => app.agents.session_changed(&app, info).await,
            };
            if let Err(error) = result {
                tracing::warn!(%error, "an agent update could not be applied");
            }
        }
    }

    /// Follows the sessions the hosts still hold after a restart, keeps
    /// hibernated agents hibernated, and ends the agents whose sessions are
    /// gone.
    pub async fn reconcile(&self, app: &App, held: crate::harness::Reconnected) -> AppResult<()> {
        #[derive(sqlx::FromRow)]
        struct Row {
            session_id: String,
            process_id: String,
            harness: String,
            bot_id: Option<String>,
            hibernated: i64,
        }
        prompts::expose_interrupted(&app.db).await?;
        let live: Vec<Row> = sqlx::query_as::<_, Row>(
            "select sessions.id as session_id, sessions.process_id, sessions.harness, sessions.bot_id,
               json_extract(sessions.runtime_state, '$.hibernatedAt') is not null as hibernated
             from sessions
             join processes on processes.id = sessions.process_id
             where sessions.exited_at is null and processes.status = 'running'
               and processes.kind = 'agent' and sessions.interface_mode = 'integrated'",
        )
        .fetch_all(app.db.read())
        .await?;
        let pending = held.pending;
        let held: HashMap<String, SessionInfo> = held
            .sessions
            .into_iter()
            .map(|info| (info.session_id.clone(), info))
            .collect();
        for row in live {
            match held.get(&row.session_id) {
                Some(info) => {
                    self.adopt_reconnected(app, info, row.hibernated != 0)
                        .await?
                }
                None if pending.contains_key(&row.session_id) => {
                    // A detached start can survive the controller. Leave its row
                    // reserved without making other agents wait for CLI startup.
                    let generation = pending[&row.session_id].clone();
                    let app = app.clone();
                    tokio::spawn(async move {
                        let Some(harness) =
                            patterm_protocol::harnesses::HarnessId::parse(&row.harness)
                        else {
                            tracing::warn!(session = %row.session_id, "unknown harness for pending start");
                            return;
                        };
                        use crate::harness::StartResolution;
                        let outcome = app
                            .harnesses
                            .watch_start(&app.supervisor, &generation, &row.session_id, harness)
                            .await;
                        let result = match outcome {
                            StartResolution::Stopped => return,
                            StartResolution::Missing if row.hibernated != 0 => {
                                app.agents.restore_hibernated(
                                    &row.session_id,
                                    &row.process_id,
                                    &row.harness,
                                );
                                Ok(())
                            }
                            StartResolution::Missing => {
                                app.agents
                                    .exited(
                                        &app,
                                        &row.session_id,
                                        &row.process_id,
                                        "failed",
                                        Some("The host did not start the agent"),
                                    )
                                    .await
                            }
                            StartResolution::Found(info) => {
                                async {
                                    if launch::ended_meanwhile(&app.db, &row.session_id).await? {
                                        return app
                                            .harnesses
                                            .stop(&row.session_id)
                                            .await
                                            .map_err(host_error);
                                    }
                                    app.agents
                                        .adopt_reconnected(&app, &info, row.hibernated != 0)
                                        .await
                                }
                                .await
                            }
                        };
                        if let Err(error) = result {
                            tracing::warn!(%error, session = %row.session_id, "could not settle a pending start after restart");
                        } else if let Some(bot_id) = row.bot_id {
                            app.bots.start_settled(&app, &bot_id).await;
                        }
                    });
                }
                None if row.hibernated != 0 => {
                    self.restore_hibernated(&row.session_id, &row.process_id, &row.harness);
                }
                None => {
                    // The host and its native process are gone; the agent can
                    // be resumed from its conversation.
                    self.exited(app, &row.session_id, &row.process_id, "exited", None)
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn adopt_reconnected(
        &self,
        app: &App,
        info: &SessionInfo,
        hibernated: bool,
    ) -> AppResult<()> {
        if info.ended || info.failure.is_some() {
            return self.session_changed(app, info.clone()).await;
        }
        launch::record_reattached_instructions(&app.db, info).await?;
        if hibernated {
            hibernation::clear_hibernated(&app.db, &info.session_id).await?;
        }
        if let Err(error) = self.track(app, &info.session_id).await {
            tracing::warn!(%error, session = %info.session_id, "a live agent could not be followed");
        }
        Ok(())
    }

    /// Starts following a session the server just launched or found.
    pub async fn track(&self, app: &App, session_id: &str) -> AppResult<()> {
        #[derive(sqlx::FromRow)]
        struct Row {
            process_id: String,
            harness: String,
        }
        let row: Row =
            sqlx::query_as::<_, Row>("select process_id, harness from sessions where id = ?")
                .bind(session_id)
                .fetch_optional(app.db.read())
                .await?
                .ok_or_else(|| not_found(session_id))?;
        // Prompts that waited for the agent before it was restarted or
        // resumed come with it. If that fails, the agent still runs.
        if let Err(error) = self.adopt_held(app, session_id, &row.process_id).await {
            tracing::warn!(%error, session = session_id, "held prompts could not be moved");
        }
        let stale_native = lock(&self.sessions)
            .get(session_id)
            .is_some_and(|followed| !followed.native_agents.is_empty());
        lock(&self.processes).insert(row.process_id.clone(), session_id.to_owned());
        lock(&self.sessions).insert(
            session_id.to_owned(),
            Followed {
                process_id: row.process_id,
                harness: row.harness,
                epoch: String::new(),
                status_revision: 0,
                native_agents: Vec::new(),
                task_revision: 0,
            },
        );
        if stale_native {
            events::data_changed(app, &[ChangeTopic::Workbench]).await;
        }
        self.follow(app, session_id).await
    }

    /// Subscribes to a session's events from a fresh snapshot.
    async fn follow(&self, app: &App, session_id: &str) -> AppResult<()> {
        let (subscribed, early) = app
            .harnesses
            .subscribe(session_id)
            .await
            .map_err(host_error)?;
        let Some(process_id) = self.process_of(session_id) else {
            return Ok(());
        };
        if let Some(followed) = lock(&self.sessions).get_mut(session_id)
            && followed.epoch != subscribed.epoch
        {
            followed.epoch = subscribed.epoch.clone();
            followed.status_revision = 0;
            followed.task_revision = 0;
        }
        // Browsers drop what they hold and read the conversation again.
        app.sockets.send_to_subscribers(
            &process_id,
            &ServerEvent::ConversationEvents(ConversationEvents {
                process_id: process_id.clone(),
                epoch: subscribed.epoch.clone(),
                resync: true,
                events: Vec::new(),
            }),
        );
        self.mark_snapshot(app, &process_id, session_id, &subscribed.snapshot)
            .await?;
        // A turn that ended while nobody followed left no status to send
        // held prompts on.
        if matches!(
            subscribed.snapshot.status,
            DeliveryStatus::Idle | DeliveryStatus::Error
        ) {
            self.flush_held(app, &process_id, false);
        }
        // Failures from before this subscription, such as at launch. A
        // replay never raises a notice the agent already had, read or not,
        // and a notice that fails never stops the agent being followed.
        for failure in &subscribed.snapshot.mcp_failures {
            if let Err(error) = crate::mcp::external::delivery::codex_failed(
                app,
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
            self.forward(app, &process_id, &subscribed.epoch, &early);
            self.apply(app, session_id, &process_id, &early).await?;
        }
        Ok(())
    }

    async fn events(&self, app: &App, session_id: &str, events: Vec<Event>) -> AppResult<()> {
        let Some(process_id) = self.process_of(session_id) else {
            return Ok(());
        };
        let epoch = lock(&self.sessions)
            .get(session_id)
            .map(|followed| followed.epoch.clone())
            .unwrap_or_default();
        let auto_on = self.auto_on_for_session(app, session_id).await;
        if auto_on {
            // Suppress raw `Permission` status flicker on the wire until the
            // central broker decides whether to auto-approve or escalate.
            let filtered: Vec<Event> = events
                .iter()
                .map(|event| match &event.change {
                    Change::Status {
                        status: DeliveryStatus::Permission,
                        ..
                    } => Event {
                        revision: event.revision,
                        change: Change::Status {
                            status: DeliveryStatus::Working,
                            detail: None,
                        },
                    },
                    _ => event.clone(),
                })
                .collect();
            self.forward(app, &process_id, &epoch, &filtered);
        } else {
            self.forward(app, &process_id, &epoch, &events);
        }
        self.apply(app, session_id, &process_id, &events).await
    }

    /// Sends events to the browsers that show the conversation.
    fn forward(&self, app: &App, process_id: &str, epoch: &str, events: &[Event]) {
        if !app.sockets.subscribed(process_id) {
            return;
        }
        app.sockets.send_to_subscribers(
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
        app: &App,
        session_id: &str,
        process_id: &str,
        events: &[Event],
    ) -> AppResult<()> {
        let mut reread = false;
        let auto_on = self.auto_on_for_session(app, session_id).await;
        for event in events {
            crate::notifications::triage::observe(process_id, &event.change);
            app.bots.observe_change(app, process_id, &event.change);
            match &event.change {
                Change::Status { status, .. } => {
                    if let Some(followed) = lock(&self.sessions).get_mut(session_id) {
                        followed.status_revision = event.revision;
                    }
                    if *status == DeliveryStatus::Permission && auto_on {
                        // Let `mark_snapshot` run the broker first so
                        // auto-approved requests never fire notifications or
                        // parent escalation.
                        reread = true;
                    } else if *status != DeliveryStatus::Unknown {
                        // A code-mode call waiting on Patterm's approval keeps
                        // the turn open while the harness reports it working.
                        let gated =
                            matches!(status, DeliveryStatus::Working | DeliveryStatus::Idle)
                                && !app.approvals.pending_for(process_id).is_empty();
                        let now = if gated && !auto_on {
                            "permission"
                        } else {
                            activity(*status)
                        };
                        self.mark_activity(app, process_id, now, false).await?;
                    }
                    // A held prompt waits for a turn that takes no input;
                    // every status retries it, and a busy agent keeps it.
                    self.flush_held(app, process_id, false);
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
                    compaction::signal(app, process_id, compaction::Signal::Disconnected).await;
                    reread = true;
                }
                Change::Tasks { background_tasks } => {
                    if let Some(count) = background_tasks {
                        self.mark_background_tasks(app, process_id, *count).await?;
                    }
                    if let Some(followed) = lock(&self.sessions).get_mut(session_id) {
                        followed.task_revision = followed.task_revision.max(event.revision);
                    }
                    reread = true;
                }
                Change::TurnBoundary => {
                    app.auto_permissions.broker.on_turn_boundary(session_id);
                    crate::notifications::activity::turn_boundary(&app.db, process_id, None)
                        .await?;
                }
                Change::McpFailed { server, error } => {
                    crate::mcp::external::delivery::codex_failed(
                        app, process_id, server, error, false,
                    )
                    .await?;
                }
                Change::Replace { .. } | Change::Append { .. } | Change::Error { .. } => {}
            }
        }
        if reread {
            match app.harnesses.snapshot(session_id).await {
                Ok(subscribed) => {
                    self.mark_snapshot(app, process_id, session_id, &subscribed.snapshot)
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
        app: &App,
        process_id: &str,
        session_id: &str,
        snapshot: &Snapshot,
    ) -> AppResult<()> {
        let native = snapshot;
        let mut snapshot = snapshot.clone();
        self.with_approvals(app, process_id, &mut snapshot).await;
        self.apply_auto_broker(app, process_id, session_id, &mut snapshot)
            .await;
        let snapshot = &snapshot;
        let newer = lock(&self.sessions)
            .get(session_id)
            .is_some_and(|followed| followed.status_revision > snapshot.revision);
        if !newer && snapshot.status != DeliveryStatus::Unknown {
            self.mark_activity(app, process_id, activity(snapshot.status), true)
                .await?;
        }
        let running = snapshot
            .tasks
            .iter()
            .filter(|task| matches!(task.status, TaskStatus::Running | TaskStatus::Pending))
            .count();
        self.mark_background_tasks(app, process_id, u32::try_from(running).unwrap_or(u32::MAX))
            .await?;
        let native_tasks = native_agent_summaries(native);
        let native_changed = match lock(&self.sessions).get_mut(session_id) {
            Some(followed) if snapshot.revision >= followed.task_revision => {
                let changed = followed.native_agents != native_tasks;
                followed.native_agents = native_tasks;
                followed.task_revision = snapshot.revision;
                changed
            }
            _ => false,
        };
        if native_changed {
            events::data_changed(app, &[ChangeTopic::Workbench]).await;
        }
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
        self.mark_goal(app, process_id, goal.as_deref()).await?;
        self.mark_asking(app, process_id, asking::pending_ask(snapshot).as_deref())
            .await?;
        self.record_snapshot_limits(app, session_id, native).await;
        self.pending_changed(app, process_id, snapshot).await;
        Ok(())
    }

    /// Records the quota windows a live snapshot carries, under the session's
    /// harness, so the usage dashboard sees them beside imported observations.
    /// Every snapshot repeats its session's latest windows; the usage store
    /// keeps only a newer observation.
    async fn record_snapshot_limits(&self, app: &App, session_id: &str, snapshot: &Snapshot) {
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
        if let Err(error) = app.usage.record_limits(&harness, limits).await {
            tracing::warn!(%error, harness, "an agent's live quota windows could not be recorded");
        }
    }

    /// What the agent waits on, for a subagent's parent: already filtered by
    /// Patterm Auto mode (which runs before `ParentRequests`).
    async fn pending_changed(&self, app: &App, process_id: &str, filtered: &Snapshot) {
        events::dispatch(
            app,
            PendingChanged {
                process_id: process_id.to_owned(),
                permissions: filtered.permissions.clone(),
                questions: filtered.questions.clone(),
                forms: filtered.forms.clone(),
            },
        )
        .await;
    }

    /// Writes the agent's activity; moving off a prompt drops what it asked.
    async fn mark_activity(
        &self,
        app: &App,
        process_id: &str,
        activity: &str,
        snapshot: bool,
    ) -> AppResult<()> {
        self.set_activity(app, process_id, activity, snapshot, false)
            .await
    }

    pub(crate) async fn set_activity(
        &self,
        app: &App,
        process_id: &str,
        activity: &str,
        snapshot: bool,
        preserve_attention: bool,
    ) -> AppResult<()> {
        if matches!(activity, "idle" | "error") {
            app.bots
                .finish_pending_external_clear(&app.db, process_id)
                .await;
        }
        let previous: Option<String> = sqlx::query_scalar(
            "select activity from processes where id = ? and status = 'running' and activity != ?",
        )
        .bind(process_id)
        .bind(activity)
        .fetch_optional(app.db.read())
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
        let changed = sqlx::query(
            "update processes set activity = ?, updated_at = ?,
               asking = case when ? in ('permission', 'question') then asking else null end
             where id = ? and status = 'running' and activity != ?",
        )
        .bind(activity)
        .bind(now_iso())
        .bind(activity)
        .bind(process_id)
        .bind(activity)
        .execute(app.db.write())
        .await?;
        if changed.rows_affected() == 0 {
            return Ok(());
        }
        events::data_changed(app, &[ChangeTopic::Workbench]).await;
        events::dispatch(
            app,
            ActivityChanged {
                process_id: process_id.to_owned(),
                previous,
                activity: activity.to_owned(),
                snapshot,
                preserve_attention,
            },
        )
        .await;
        Ok(())
    }

    /// Background tasks only change how rows look; they don't touch
    /// `updated_at`, which idle timers read.
    async fn mark_background_tasks(
        &self,
        app: &App,
        process_id: &str,
        count: u32,
    ) -> AppResult<()> {
        let changed = sqlx::query(
            "update processes set background_tasks = ?
             where id = ? and status = 'running' and background_tasks != ?",
        )
        .bind(i64::from(count))
        .bind(process_id)
        .bind(i64::from(count))
        .execute(app.db.write())
        .await?;
        if changed.rows_affected() > 0 {
            events::data_changed(app, &[ChangeTopic::Workbench]).await;
        }
        Ok(())
    }

    async fn mark_goal(&self, app: &App, process_id: &str, value: Option<&str>) -> AppResult<()> {
        let changed = sqlx::query(
            "update processes set goal_status = ? where id = ? and status = 'running' and goal_status is not ?",
        )
        .bind(value)
        .bind(process_id)
        .bind(value)
        .execute(app.db.write())
        .await?;
        if changed.rows_affected() > 0 {
            events::data_changed(app, &[ChangeTopic::Workbench]).await;
        }
        Ok(())
    }

    /// What a waiting agent asks, for its list row. A read that lands after
    /// the answer moved the agent on writes nothing.
    async fn mark_asking(
        &self,
        app: &App,
        process_id: &str,
        asking: Option<&str>,
    ) -> AppResult<()> {
        let changed = sqlx::query(
            "update processes set asking = ? where id = ? and status = 'running' and asking is not ?
               and (? is null or activity in ('permission', 'question'))",
        )
        .bind(asking)
        .bind(process_id)
        .bind(asking)
        .bind(asking)
        .execute(app.db.write())
        .await?;
        if changed.rows_affected() > 0 {
            events::data_changed(app, &[ChangeTopic::Workbench]).await;
        }
        Ok(())
    }

    /// A session ended or failed by itself.
    async fn session_changed(&self, app: &App, info: SessionInfo) -> AppResult<()> {
        if let Some(saved) = &info.saved {
            launch::save_settings(&app.db, &info.session_id, saved).await?;
        }
        if !info.ended && info.failure.is_none() {
            return Ok(());
        }
        let process_id: Option<String> = match self.process_of(&info.session_id) {
            Some(process_id) => Some(process_id),
            None => {
                sqlx::query_scalar("select process_id from sessions where id = ?")
                    .bind(&info.session_id)
                    .fetch_optional(app.db.read())
                    .await?
            }
        };
        let Some(process_id) = process_id else {
            return Ok(());
        };
        self.exited(
            app,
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
        app: &App,
        session_id: &str,
        process_id: &str,
        status: &str,
        failure: Option<&str>,
    ) -> AppResult<()> {
        self.forget(session_id);
        app.bots.forget_process(app, process_id);
        // An ended CLI can't work its todos; reconciliation would drop
        // these leases at the next start anyway.
        if let Err(error) = crate::context::todos::release_process_leases(&app.db, process_id).await
        {
            tracing::debug!(%error, "an ended agent's todo leases could not be released");
        }
        app.approvals.cancel_for(app, process_id);
        app.auto_permissions
            .broker
            .cancel_process(process_id, Some(session_id));
        if let Err(error) = app.parent_requests.clear(app, process_id).await {
            tracing::debug!(%error, "an agent's routed requests could not be cleared");
        }
        let launched = launch::Launched {
            session_id: session_id.to_owned(),
            process_id: process_id.to_owned(),
            harness: String::new(),
            name: String::new(),
        };
        launch::ended(
            app,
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

    pub fn is_live(&self, process_id: &str) -> bool {
        lock(&self.processes).contains_key(process_id)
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

    /// A replacement can reuse the process, but its children belong to its own session.
    pub fn native_agents_for_session(&self, session_id: &str) -> Vec<Task> {
        lock(&self.sessions)
            .get(session_id)
            .map(|followed| followed.native_agents.clone())
            .unwrap_or_default()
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
    pub fn live(&self, process_id: &str) -> AppResult<String> {
        self.session_of(process_id).ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                format!("process {process_id} is not a running Integrated agent"),
            )
        })
    }

    /// The conversation as its host holds it now. A hibernated agent's is
    /// what it was when it hibernated; reading it doesn't wake it.
    pub async fn snapshot(&self, app: &App, process_id: &str) -> AppResult<Subscribed> {
        let session_id = self.live(process_id)?;
        if let Some(hibernated) = self.hibernated_snapshot(process_id) {
            return Ok(hibernated);
        }
        // Reading a conversation counts as using the agent, as in TS.
        self.touch(process_id);
        app.harnesses
            .snapshot(&session_id)
            .await
            .map_err(host_error)
    }

    /// The conversation as its host holds it now, with an imported archive
    /// when the runtime cannot read back its own older turns.
    pub async fn conversation_snapshot(
        &self,
        app: &App,
        process_id: &str,
    ) -> AppResult<Subscribed> {
        let start = std::time::Instant::now();
        let mut subscribed = self.snapshot(app, process_id).await?;
        let read = start.elapsed();
        let asleep = self.is_hibernated(process_id);
        if !asleep {
            self.add_archive_fallback(app, process_id, &mut subscribed.snapshot)
                .await?;
        }
        self.add_handoff_splice(app, process_id, &mut subscribed.snapshot)
            .await?;
        tracing::debug!(
            target: "patterm::thread_load",
            process = process_id,
            asleep,
            snapshot_us = read.as_micros() as u64,
            archive_us = (start.elapsed() - read).as_micros() as u64,
            "read conversation snapshot"
        );
        Ok(subscribed)
    }

    /// Claude always reaches its imported archive; Codex only when its own
    /// projection says its history is unavailable. The cursor starts at the
    /// earliest live row, or the session start when the host has no times.
    async fn add_archive_fallback(
        &self,
        app: &App,
        process_id: &str,
        snapshot: &mut Snapshot,
    ) -> AppResult<()> {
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
        let row: Option<(String, Option<String>, String)> =
            sqlx::query_as("select project_id, resume_id, started_at from sessions where id = ?")
                .bind(&session_id)
                .fetch_optional(app.db.read())
                .await?;
        let Some((project_id, Some(resume_id), started_at)) = row else {
            return Ok(());
        };
        let history = app
            .history
            .get()
            .ok()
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
        app: &App,
        process_id: &str,
        cursor: &str,
    ) -> AppResult<patterm_protocol::conversation::OlderPage> {
        let session_id = self.live(process_id)?;
        if cursor.starts_with(sync::PREFIX) {
            return sync::older(self.conversation_snapshot(app, process_id).await?, cursor);
        }
        if cursor.starts_with(archive::HANDOFF_PREFIX) {
            return self.handoff_older(app, &session_id, cursor).await;
        }
        if cursor.starts_with(archive::PREFIX) {
            let mut page = self
                .archive_older(app, process_id, &session_id, cursor)
                .await?;
            if page.cursor.is_none() {
                self.chain_handoff_after_end(app, &session_id, &mut page)
                    .await?;
            }
            return Ok(page);
        }
        if let Some(page) = self.hibernated_older(process_id) {
            return Ok(page);
        }
        let mut page = app
            .harnesses
            .older(&session_id, cursor)
            .await
            .map_err(host_error)?;
        if page.cursor.is_none() {
            self.chain_handoff_after_end(app, &session_id, &mut page)
                .await?;
        }
        Ok(page)
    }

    /// When a session was handed off from an earlier conversation and its
    /// snapshot starts at the beginning of the new session (`history_cursor` is
    /// `None`), prepends the Handoff Divider row and attaches a `handoff:` cursor
    /// pointing to the predecessor conversation's tail so the UI splices it above
    /// the divider seamlessly.
    async fn add_handoff_splice(
        &self,
        app: &App,
        process_id: &str,
        snapshot: &mut Snapshot,
    ) -> AppResult<()> {
        let Some(session_id) = self.session_of(process_id) else {
            return Ok(());
        };
        if snapshot.history_cursor.is_some() {
            return Ok(());
        }
        let Some((project_id, from_session_id, from_conv_id, info)) =
            self.session_handoff_row(app, &session_id).await?
        else {
            return Ok(());
        };
        let divider_id = format!("handoff_divider:{session_id}");
        if !snapshot.messages.iter().any(|m| m.id == divider_id) {
            snapshot.messages.insert(
                0,
                patterm_protocol::conversation::Message::handoff_divider(divider_id, info),
            );
        }
        if let Some((conv_id, count)) = self
            .resolve_predecessor_history(
                app,
                &project_id,
                from_session_id.as_deref(),
                from_conv_id.as_deref(),
            )
            .await?
            && count > 0
        {
            snapshot.history_cursor = Some(archive::handoff_cursor(&conv_id, count, None, 0));
            snapshot.history_unavailable = Some(false);
        }
        Ok(())
    }

    /// When paging through a handed-off session's own archive/native history
    /// reaches its earliest row (`cursor == None`), chains into the predecessor
    /// conversation via a `handoff:` cursor (with the divider attached) or
    /// directly emits the divider when no archived predecessor exists.
    async fn chain_handoff_after_end(
        &self,
        app: &App,
        session_id: &str,
        page: &mut patterm_protocol::conversation::OlderPage,
    ) -> AppResult<()> {
        let Some((project_id, from_session_id, from_conv_id, info)) =
            self.session_handoff_row(app, session_id).await?
        else {
            return Ok(());
        };
        if let Some((conv_id, count)) = self
            .resolve_predecessor_history(
                app,
                &project_id,
                from_session_id.as_deref(),
                from_conv_id.as_deref(),
            )
            .await?
            && count > 0
        {
            page.cursor = Some(archive::handoff_cursor(
                &conv_id,
                count,
                Some(session_id),
                0,
            ));
        } else {
            let divider_id = format!("handoff_divider:{session_id}");
            page.messages.insert(
                0,
                patterm_protocol::conversation::Message::handoff_divider(divider_id, info),
            );
        }
        Ok(())
    }

    async fn handoff_older(
        &self,
        app: &App,
        session_id: &str,
        cursor: &str,
    ) -> AppResult<patterm_protocol::conversation::OlderPage> {
        let empty = || patterm_protocol::conversation::OlderPage {
            messages: Vec::new(),
            cursor: None,
            archived_messages: Vec::new(),
        };
        let pos = archive::decode_handoff(cursor)?;
        let project_id: Option<String> =
            sqlx::query_scalar("select project_id from sessions where id = ?")
                .bind(session_id)
                .fetch_optional(app.db.read())
                .await?;
        let Some(project_id) = project_id else {
            return Ok(empty());
        };
        let Some(running) = app.history.get().ok() else {
            return Ok(empty());
        };
        // First page of a spliced predecessor is compact (40 rows) so initial
        // auto-splice stays snappy; deeper scroll-up uses the standard page size.
        let page_size = if pos.depth == 0 { 40 } else { archive::PAGE };
        let (rows, next_offset) = archive::read_handoff_page(
            &running.history,
            &pos.conversation_id,
            &project_id,
            pos.end,
            page_size,
        )
        .await?;
        let mut messages = Vec::new();
        if let Some(divider_sid) = &pos.divider_session_id
            && let Some((_, _, _, info)) = self.session_handoff_row(app, divider_sid).await?
        {
            messages.push(patterm_protocol::conversation::Message::handoff_divider(
                format!("handoff_divider:{divider_sid}"),
                info,
            ));
        }
        let next_cursor = if next_offset > 0 {
            Some(archive::handoff_cursor(
                &pos.conversation_id,
                next_offset,
                None,
                pos.depth.saturating_add(1).min(16),
            ))
        } else if pos.depth < 8 {
            // Reached the start of this predecessor conversation: check if it
            // was itself handed off from an even earlier conversation.
            self.predecessor_cursor_for_conversation(
                app,
                &project_id,
                &pos.conversation_id,
                pos.depth,
            )
            .await?
        } else {
            None
        };
        Ok(patterm_protocol::conversation::OlderPage {
            messages,
            cursor: next_cursor,
            archived_messages: archive::values(&rows)?,
        })
    }

    async fn session_handoff_row(
        &self,
        app: &App,
        session_id: &str,
    ) -> AppResult<
        Option<(
            String,
            Option<String>,
            Option<String>,
            patterm_protocol::conversation::HandoffInfo,
        )>,
    > {
        #[derive(sqlx::FromRow)]
        struct Row {
            project_id: String,
            handoff_from_session_id: Option<String>,
            handoff_from_conversation_id: Option<String>,
            handoff_meta: Option<String>,
        }
        let row: Option<Row> = sqlx::query_as(
            "select project_id, handoff_from_session_id, handoff_from_conversation_id, handoff_meta
             from sessions where id = ? and handoff_meta is not null",
        )
        .bind(session_id)
        .fetch_optional(app.db.read())
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let Some(meta_raw) = row.handoff_meta else {
            return Ok(None);
        };
        let Ok(info) =
            serde_json::from_str::<patterm_protocol::conversation::HandoffInfo>(&meta_raw)
        else {
            return Ok(None);
        };
        Ok(Some((
            row.project_id,
            row.handoff_from_session_id,
            row.handoff_from_conversation_id,
            info,
        )))
    }

    async fn resolve_predecessor_history(
        &self,
        app: &App,
        project_id: &str,
        from_session_id: Option<&str>,
        from_conv_id: Option<&str>,
    ) -> AppResult<Option<(String, i64)>> {
        let Ok(running) = app.history.get() else {
            return Ok(None);
        };
        let reader = running.history.reader();
        let conv_id = if let Some(id) = from_conv_id.filter(|s| !s.is_empty()) {
            Some(id.to_owned())
        } else if let Some(sid) = from_session_id.filter(|s| !s.is_empty()) {
            let row: Option<(String, Option<String>)> =
                sqlx::query_as("select harness, resume_id from sessions where id = ?")
                    .bind(sid)
                    .fetch_optional(app.db.read())
                    .await?;
            match row {
                Some((harness, resume_id)) => reader
                    .conversation_for_session(project_id, sid, Some(&harness), resume_id.as_deref())
                    .await
                    .ok()
                    .flatten(),
                None => None,
            }
        } else {
            None
        };
        let Some(conv_id) = conv_id else {
            return Ok(None);
        };
        let Some(conv) = reader.find_conversation(&conv_id).await.ok().flatten() else {
            return Ok(None);
        };
        if conv.project_id.as_deref() != Some(project_id) {
            return Ok(None);
        }
        Ok(Some((conv.id, conv.message_count.max(0))))
    }

    async fn predecessor_cursor_for_conversation(
        &self,
        app: &App,
        project_id: &str,
        conversation_id: &str,
        depth: u8,
    ) -> AppResult<Option<String>> {
        let Ok(running) = app.history.get() else {
            return Ok(None);
        };
        let Some(conv) = running
            .history
            .reader()
            .find_conversation(conversation_id)
            .await
            .ok()
            .flatten()
        else {
            return Ok(None);
        };
        let session_id: Option<String> = if let Some(sid) = conv.session_id.as_deref() {
            Some(sid.to_owned())
        } else if let Some(native_id) = conv.provider_conversation_id.as_deref() {
            sqlx::query_scalar(
                "select id from sessions
                 where project_id = ? and harness = ? and resume_id = ? and handoff_meta is not null
                 order by started_at desc limit 1",
            )
            .bind(project_id)
            .bind(&conv.provider)
            .bind(native_id)
            .fetch_optional(app.db.read())
            .await?
        } else {
            None
        };
        let Some(sid) = session_id else {
            return Ok(None);
        };
        let Some((_, from_sid, from_conv, _)) = self.session_handoff_row(app, &sid).await? else {
            return Ok(None);
        };
        let Some((prev_conv_id, prev_count)) = self
            .resolve_predecessor_history(app, project_id, from_sid.as_deref(), from_conv.as_deref())
            .await?
        else {
            return Ok(None);
        };
        if prev_conv_id == conversation_id || prev_count <= 0 {
            return Ok(None);
        }
        Ok(Some(archive::handoff_cursor(
            &prev_conv_id,
            prev_count,
            Some(&sid),
            depth.saturating_add(1),
        )))
    }

    async fn archive_older(
        &self,
        app: &App,
        process_id: &str,
        session_id: &str,
        cursor: &str,
    ) -> AppResult<patterm_protocol::conversation::OlderPage> {
        let empty = || patterm_protocol::conversation::OlderPage {
            messages: Vec::new(),
            cursor: None,
            archived_messages: Vec::new(),
        };
        let Some(harness) = self.harness_of(process_id) else {
            return Ok(empty());
        };
        let row: Option<(String, Option<String>)> =
            sqlx::query_as("select project_id, resume_id from sessions where id = ?")
                .bind(session_id)
                .fetch_optional(app.db.read())
                .await?;
        let Some((project_id, Some(resume_id))) = row else {
            return Ok(empty());
        };
        let history = app
            .history
            .get()
            .ok()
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
    pub async fn command(&self, app: &App, process_id: &str, command: Command) -> AppResult<Value> {
        let session_id = self.live(process_id)?;
        if matches!(command, Command::Interrupt) {
            app.bots.mark_interrupted(process_id);
            app.auto_permissions
                .broker
                .cancel_process(process_id, Some(&session_id));
        }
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
        self.ensure_awake(app, process_id).await?;
        app.harnesses
            .command(&session_id, command)
            .await
            .map_err(host_error)
    }

    /// Shows Patterm's approvals among the harness's permissions. They're
    /// what the agent waits on while the harness reports it working.
    pub(crate) async fn with_approvals(
        &self,
        app: &App,
        process_id: &str,
        snapshot: &mut Snapshot,
    ) {
        let approvals = app.approvals.pending_for(process_id);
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

    /// An approval was asked for or answered. Routes through the central
    /// Auto mode broker first so `patterm_mcp_perm_*` cards share the exact
    /// same pipeline and flicker suppression as native harness permissions.
    pub async fn approvals_changed(&self, app: &App, process_id: &str) {
        if let Some(session_id) = self.session_of(process_id)
            && !self.is_hibernated(process_id)
            && let Ok(subscribed) = app.harnesses.snapshot(&session_id).await
        {
            if let Err(error) = self
                .mark_snapshot(app, process_id, &session_id, &subscribed.snapshot)
                .await
            {
                tracing::debug!(%error, process = process_id, "an agent's approvals could not be marked");
            }
            self.resync(app, process_id).await;
            return;
        }
        let approvals = app.approvals.pending_for(process_id);
        let marked = match approvals.first() {
            Some(first) => {
                let ask = asking::permission_ask(first);
                match self
                    .mark_activity(app, process_id, "permission", false)
                    .await
                {
                    Ok(()) => self.mark_asking(app, process_id, Some(&ask)).await,
                    Err(error) => Err(error),
                }
            }
            None => {
                let current: Option<String> =
                    sqlx::query_scalar("select activity from processes where id = ?")
                        .bind(process_id)
                        .fetch_optional(app.db.read())
                        .await
                        .ok()
                        .flatten();
                if current.as_deref() == Some("permission") {
                    self.mark_activity(app, process_id, "working", false).await
                } else {
                    Ok(())
                }
            }
        };
        if let Err(error) = marked {
            tracing::debug!(%error, process = process_id, "an agent's approvals could not be marked");
        }
        // A subagent's parent hears of them beside the harness's requests.
        if requests::ParentRequests::handles(&app.db, process_id)
            .await
            .unwrap_or(false)
            && let Ok(subscribed) = self.snapshot(app, process_id).await
        {
            self.pending_changed(app, process_id, &subscribed.snapshot)
                .await;
        }
        self.resync(app, process_id).await;
    }

    /// Returns the transcript messages of a running or hibernated agent without
    /// waking it or updating idle-touch timers.
    pub(crate) async fn peek_messages(
        &self,
        app: &App,
        process_id: &str,
    ) -> Option<Vec<patterm_protocol::conversation::Message>> {
        if let Some(hibernated) = self.hibernated_snapshot(process_id) {
            return Some(hibernated.snapshot.messages);
        }
        let session_id = self.live(process_id).ok()?;
        app.harnesses
            .snapshot(&session_id)
            .await
            .ok()
            .map(|sub| sub.snapshot.messages)
    }

    /// Returns whether `process_id` or any ancestor along `parent_process_id`
    /// is currently acting on untrusted external MCP event context.
    pub(crate) async fn has_external_context_chain(&self, app: &App, process_id: &str) -> bool {
        let mut current = Some(process_id.to_owned());
        let mut visited = HashSet::new();
        for _ in 0..8 {
            let Some(pid) = current.take() else {
                break;
            };
            if !visited.insert(pid.clone()) {
                break;
            }
            let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                "select s.bot_id, p.parent_process_id
                 from processes p
                 left join sessions s on s.process_id = p.id
                 where p.id = ?
                 order by s.started_at desc
                 limit 1",
            )
            .bind(&pid)
            .fetch_optional(app.db.read())
            .await
            .ok()
            .flatten();
            let (bot_id, parent_pid) = row.unwrap_or_default();
            if app
                .bots
                .has_external_context(&app.db, bot_id.as_deref(), &pid)
                .await
            {
                return true;
            }
            current = parent_pid;
        }
        false
    }

    /// Runs the central Auto mode permission broker over `snapshot`.
    pub(crate) async fn apply_auto_broker(
        &self,
        app: &App,
        process_id: &str,
        session_id: &str,
        snapshot: &mut Snapshot,
    ) {
        let Ok(settings) = app.auto_permissions.settings(&app.db).await else {
            return;
        };
        #[derive(sqlx::FromRow)]
        struct SessionMeta {
            harness: String,
            session_role: String,
            parent_process_id: Option<String>,
            placement: String,
            cwd: Option<String>,
            project_name: Option<String>,
        }
        let meta = sqlx::query_as::<_, SessionMeta>(
            "select s.harness, s.session_role, p.parent_process_id, s.placement, coalesce(s.cwd, p.cwd) as cwd, pr.name as project_name
             from sessions s
             left join processes p on p.id = s.process_id
             left join projects pr on pr.id = s.project_id
             where s.id = ?",
        )
        .bind(session_id)
        .fetch_optional(app.db.read())
        .await
        .ok()
        .flatten();
        let Some(meta) = meta else {
            return;
        };
        if meta.placement == "sandbox" {
            return;
        }
        let untrusted_external_context = self.has_external_context_chain(app, process_id).await;
        let worktrees: Vec<String> = sqlx::query_scalar(
            "select w.path from session_worktrees sw
             join worktrees w on w.id = sw.worktree_id
             where sw.session_id = ?",
        )
        .bind(session_id)
        .fetch_all(app.db.read())
        .await
        .unwrap_or_default();
        app.auto_permissions.broker.process_snapshot(
            app,
            process_id,
            session_id,
            &meta.harness,
            &meta.session_role,
            meta.cwd.as_deref().unwrap_or_default(),
            meta.project_name.as_deref().unwrap_or_default(),
            &worktrees,
            meta.parent_process_id.as_deref(),
            untrusted_external_context,
            &settings,
            snapshot,
        );
    }

    async fn auto_on_for_session(&self, app: &App, session_id: &str) -> bool {
        let Ok(settings) = app.auto_permissions.settings(&app.db).await else {
            return false;
        };
        if settings.mode != patterm_protocol::auto_permissions::AutoPermissionMode::On {
            return false;
        }
        let row: Option<(String, String, String)> =
            sqlx::query_as("select harness, session_role, placement from sessions where id = ?")
                .bind(session_id)
                .fetch_optional(app.db.read())
                .await
                .ok()
                .flatten();
        row.is_some_and(|(harness, role, placement)| {
            placement != "sandbox" && settings.evaluates_harness(&harness, &role)
        })
    }

    /// Sends an automatic one-time (`Once`) approval reply from the central
    /// broker without recording it as a user click.
    pub(crate) async fn reply_permission_auto(
        &self,
        app: &App,
        process_id: &str,
        request_id: &str,
    ) -> AppResult<()> {
        if Approvals::handles(request_id) {
            if !app
                .approvals
                .reply(app, process_id, request_id, &PermissionReply::Once)
                .await?
            {
                return Err(AppError::http(
                    StatusCode::CONFLICT,
                    "This MCP tool permission request is no longer pending",
                ));
            }
            return Ok(());
        }
        self.command(
            app,
            process_id,
            Command::Permission {
                request_id: request_id.to_owned(),
                reply: PermissionReply::Once,
            },
        )
        .await
        .map(drop)
    }

    /// Re-runs snapshot marking and notifies subscribers once the broker
    /// escalates a previously withheld permission to the user.
    pub(crate) async fn refresh_after_auto_escalation(
        &self,
        app: &App,
        process_id: &str,
        session_id: &str,
    ) {
        if let Ok(subscribed) = app.harnesses.snapshot(session_id).await {
            let _ = self
                .mark_snapshot(app, process_id, session_id, &subscribed.snapshot)
                .await;
        }
        self.resync(app, process_id).await;
    }

    /// Stops an agent's CLI and marks it `stopped`; the conversation stays
    /// resumable. A host that refuses to stop leaves the agent running. An
    /// agent with no live session only has its rows ended.
    pub async fn stop(&self, app: &App, process_id: &str) -> AppResult<()> {
        // If this process is a provisioning sandbox, trigger provisioning
        // cancellation so no remote Sprite is orphaned; if ready, close only
        // the server-side bridge without destroying the remote Sprite (destroy
        // is always explicit with confirmation).
        if let Ok(Some(sandbox)) =
            crate::sandboxes::store::find_row_by_process(&app.db, process_id).await
        {
            // Provisioning holds this lock from publishing Ready through track().
            // Even a Ready row can still be waiting for its harness subscription.
            let _send_guard = self.hold_send_chain(process_id).await;
            if sandbox.state == "provisioning"
                && crate::sandboxes::store::mark_cancelling_cas(&app.db, &sandbox.id).await?
            {
                let _ = crate::sandboxes::store::archive_and_clear_held_prompts(
                    &app.db,
                    &sandbox.id,
                    process_id,
                )
                .await;
                app.sandboxes.trigger_cancel(&sandbox.id);
            }
            app.sandboxes.close_bridge(&sandbox.id);
        }
        // A hibernated agent has no CLI to stop. This waits for a hibernate
        // or wake in flight, so the two never cross.
        if let Some(session_id) = self.end_hibernation(&app.db, process_id).await? {
            return self
                .exited(app, &session_id, process_id, "stopped", None)
                .await;
        }
        if let Some(session_id) = self.session_of(process_id) {
            app.harnesses.stop(&session_id).await.map_err(host_error)?;
            return self
                .exited(app, &session_id, process_id, "stopped", None)
                .await;
        }
        let session_id: Option<String> = sqlx::query_scalar(
            "select id from sessions where process_id = ?
             order by exited_at is null desc, started_at desc limit 1",
        )
        .bind(process_id)
        .fetch_optional(app.db.read())
        .await?;
        let Some(session_id) = session_id else {
            return Ok(());
        };
        self.exited(app, &session_id, process_id, "stopped", None)
            .await?;
        // End the rows first: a launch that installs its route after this
        // stop will see the ended session when it starts following.
        match app.harnesses.stop(&session_id).await {
            Ok(()) => self.forget(&session_id),
            Err(error) => {
                tracing::debug!(%error, process = process_id, "the unfollowed agent could not be stopped");
            }
        }
        Ok(())
    }

    /// Stops an agent's CLI if a host still holds it, as when closing an
    /// agent already marked ended.
    pub async fn stop_if_live(&self, app: &App, process_id: &str) -> AppResult<()> {
        match self.session_of(process_id) {
            Some(_) => self.stop(app, process_id).await,
            None => Ok(()),
        }
    }
}

const NATIVE_LABEL_FALLBACK: &str = "Subagent";
const NATIVE_LABEL_LIMIT: usize = 80;

/// Native children as the workbench lists them: only real agents, with no
/// task output and a one-line, length-capped label. The adapters own the
/// label's meaning and use a generic label when they have no safe name.
fn native_agent_summaries(snapshot: &Snapshot) -> Vec<Task> {
    snapshot
        .tasks
        .iter()
        .filter(|task| task.native_agent.is_some())
        .map(|task| {
            let mut summary = task.clone();
            summary.label = sanitized_native_label(&task.label);
            summary.detail = None;
            summary
        })
        .collect()
}

fn sanitized_native_label(label: &str) -> String {
    let line = label
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return NATIVE_LABEL_FALLBACK.to_owned();
    }
    if collapsed.chars().count() <= NATIVE_LABEL_LIMIT {
        return collapsed;
    }
    let cut: String = collapsed.chars().take(NATIVE_LABEL_LIMIT - 1).collect();
    format!("{}…", cut.trim_end())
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

/// A host's refusal is the caller's to see, in the harness's own words,
/// which are written for people. A transport failure is the server's: the
/// caller gets what to do next, and only the kind of failure is logged,
/// since a protocol error can quote what the host sent.
pub(crate) fn host_error(error: HostError) -> AppError {
    let (kind, message) = match error {
        HostError::Refused(message) | HostError::StartRefused { message, .. } => {
            return AppError::http(StatusCode::CONFLICT, message);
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
    AppError::http(StatusCode::BAD_GATEWAY, message)
}

const HOST_UNAVAILABLE: &str = "The agent's host is unavailable. Try again shortly";

fn not_found(session_id: &str) -> AppError {
    AppError::http(
        StatusCode::NOT_FOUND,
        format!("unknown session: {session_id}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_summaries_keep_only_native_agents_and_cap_labels() {
        let snapshot: Snapshot = serde_json::from_value(json!({
            "revision": 3,
            "status": "working",
            "messages": [],
            "permissions": [],
            "questions": [],
            "forms": [],
            "tasks": [
                {
                    "id": "spawn_1",
                    "label": "Reviewer\nPrivate prompt detail",
                    "kind": "subagent",
                    "status": "running",
                    "detail": "thinking about the prompt",
                    "nativeAgent": { "toolIds": ["spawn_1"], "readable": true }
                },
                {
                    "id": "shell_1",
                    "label": "cargo test",
                    "kind": "shell",
                    "status": "running"
                },
                {
                    "id": "spawn_2",
                    "label": "x",
                    "status": "completed",
                    "nativeAgent": { "parentNativeId": "spawn_1", "readable": false }
                }
            ],
            "queue": [],
            "controls": { "selectors": [], "commands": [] }
        }))
        .expect("fixture");
        let summaries = native_agent_summaries(&snapshot);
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].id, "spawn_1");
        assert_eq!(summaries[0].label, "Reviewer");
        assert_eq!(summaries[0].detail, None);
        assert_eq!(summaries[1].id, "spawn_2");
        assert_eq!(
            summaries[1]
                .native_agent
                .as_ref()
                .and_then(|agent| agent.parent_native_id.as_deref()),
            Some("spawn_1")
        );
        assert_eq!(sanitized_native_label(&"y".repeat(200)).chars().count(), 80);
        assert_eq!(sanitized_native_label(" \n "), NATIVE_LABEL_FALLBACK);

        let agents = Agents::default();
        lock(&agents.processes).insert("reused".into(), "current".into());
        lock(&agents.sessions).insert(
            "current".into(),
            Followed {
                process_id: "reused".into(),
                harness: "opencode".into(),
                epoch: String::new(),
                status_revision: 0,
                task_revision: 0,
                native_agents: summaries.clone(),
            },
        );
        assert_eq!(agents.native_agents_for_session("current"), summaries);
        assert!(agents.native_agents_for_session("previous").is_empty());
    }
}
