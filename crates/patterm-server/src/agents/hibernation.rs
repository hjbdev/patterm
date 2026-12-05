//! Hibernating idle Integrated agents and waking them (TypeScript
//! `IntegratedAgentService` hibernation and `HarnessLauncher.wakeIntegrated`).
//!
//! A sweep stops the CLI of an agent that has been idle, with nothing in
//! flight, for `PATTERM_IDLE_HIBERNATE_MS` (90 minutes by default; 0 turns
//! it off). Its process and session rows stay running and idle, with the
//! same IDs and MCP identity, and `runtime_state.hibernatedAt` marks it, so
//! a restart keeps it hibernated. Anything that needs the CLI (a prompt, a
//! command, the owner opening its conversation) wakes it first: its
//! conversation resumes under the same session. Reads such as
//! `get_conversation_output` don't wake it; they see the conversation as it
//! was when it hibernated, kept in memory, or nothing after a restart.
//!
//! Claude, Codex and Antigravity hibernate. OpenCode doesn't: one shared
//! daemon serves all its sessions, so there's no process to retire.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::db;
use laravel::time::Timestamp;
use patterm_protocol::conversation::{DeliveryStatus, OlderPage, Snapshot};
use patterm_protocol::harness_host::Subscribed;
use patterm_protocol::timers::TimerStatus;

use super::{Agents, Followed, lock};
use crate::database::{APP, APP_READ};
use crate::harness::Harnesses;

/// How long an agent idles before it hibernates, unless the environment
/// says otherwise.
const DEFAULT_IDLE: Duration = Duration::from_secs(90 * 60);

/// What the server keeps of hibernated agents and their wakes.
#[derive(Debug, Default)]
pub struct State {
    /// Hibernated agents, by process ID.
    asleep: Mutex<HashMap<String, Asleep>>,
    /// One hibernate or wake at a time per agent.
    transitions: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// When each agent was last used, in milliseconds since the epoch.
    touched: Mutex<HashMap<String, i64>>,
    /// Agents something keeps awake, such as a bot's voice call.
    holds: Arc<Mutex<HashMap<String, usize>>>,
    sweeping: AtomicBool,
}

/// A hibernated agent: its session, and its conversation as it was.
#[derive(Clone, Debug)]
struct Asleep {
    session_id: String,
    epoch: String,
    snapshot: Snapshot,
}

/// Keeps an agent from hibernating while it's held; see
/// [`Agents::keep_awake`].
#[must_use]
pub struct KeepAwake {
    holds: Arc<Mutex<HashMap<String, usize>>>,
    process_id: String,
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        let mut holds = lock(&self.holds);
        if let Some(count) = holds.get_mut(&self.process_id) {
            *count -= 1;
            if *count == 0 {
                holds.remove(&self.process_id);
            }
        }
    }
}

/// Whether a harness's agents hibernate.
pub fn supported(harness: &str) -> bool {
    matches!(harness, "claude" | "codex" | "agy")
}

/// The idle time before hibernating, or `None` when it's turned off.
fn idle_limit() -> Option<Duration> {
    match std::env::var("PATTERM_IDLE_HIBERNATE_MS") {
        Ok(raw) if !raw.trim().is_empty() => match raw.trim().parse::<u64>() {
            Ok(0) => None,
            Ok(ms) => Some(Duration::from_millis(ms)),
            Err(_) => Some(DEFAULT_IDLE),
        },
        _ => Some(DEFAULT_IDLE),
    }
}

/// Sweeps for idle agents until the server stops. Run once, after the
/// agents are reconciled.
pub async fn run(agents: Arc<Agents>) {
    let Some(idle) = idle_limit() else {
        return;
    };
    let every = (idle / 4).clamp(Duration::from_secs(5), Duration::from_secs(60));
    let mut ticks = tokio::time::interval(every);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        if let Err(error) = agents.sweep_idle(idle).await {
            tracing::warn!(%error, "the idle agent sweep failed");
        }
    }
}

#[derive(db::FromRow)]
struct Candidate {
    process_id: String,
    session_id: String,
    updated_at: String,
    harness: String,
    cwd: Option<String>,
    resume_id: String,
}

/// Idle agents with nothing running, waiting or asked, as TS's sweep chose
/// them, with `$extra` conditions.
macro_rules! candidates {
    ($extra:literal) => {
        concat!(
            "select processes.id as process_id, sessions.id as session_id,
               processes.updated_at, sessions.harness,
               coalesce(sessions.cwd, processes.cwd) as cwd, sessions.resume_id
             from processes join sessions on sessions.process_id = processes.id
             where processes.status = 'running'
               and processes.activity = 'idle'
               and processes.background_tasks = 0
               and processes.goal_status is null
               and processes.asking is null
               and sessions.exited_at is null
               and sessions.resume_id is not null
               and sessions.harness is not null",
            $extra
        )
    };
}

impl Agents {
    /// Marks an agent used now, which puts off its hibernation.
    pub(crate) fn touch(&self, process_id: &str) {
        lock(&self.hibernation.touched)
            .insert(process_id.to_owned(), Timestamp::now().as_millisecond());
    }

    pub fn is_hibernated(&self, process_id: &str) -> bool {
        lock(&self.hibernation.asleep).contains_key(process_id)
    }

    /// Keeps an agent awake until the guard drops: a bot holds one while
    /// its voice call runs, as TS's `relay.voiceActive` did.
    pub fn keep_awake(&self, process_id: &str) -> KeepAwake {
        *lock(&self.hibernation.holds)
            .entry(process_id.to_owned())
            .or_default() += 1;
        KeepAwake {
            holds: Arc::clone(&self.hibernation.holds),
            process_id: process_id.to_owned(),
        }
    }

    /// Whether something keeps the agent from hibernating however long it
    /// idles: a hold ([`keep_awake`](Self::keep_awake)), idle compaction,
    /// or a pending timer it owns (TS's `isBusy`).
    pub async fn is_hibernation_exempt(&self, process_id: &str) -> laravel::Result<bool> {
        if lock(&self.hibernation.holds).contains_key(process_id) {
            return Ok(true);
        }
        if super::compaction::compacting(process_id).await? {
            return Ok(true);
        }
        if crate::bots::voice::voice_active(process_id).await {
            return Ok(true);
        }
        let timers = laravel::resolve::<crate::timers::Timers>().await?;
        Ok(timers.list().iter().any(|timer| {
            timer.status == TimerStatus::Pending
                && timer.owner_process_id.as_deref() == Some(process_id)
        }))
    }

    /// The conversation as it was when the agent hibernated.
    pub(super) fn hibernated_snapshot(&self, process_id: &str) -> Option<Subscribed> {
        lock(&self.hibernation.asleep)
            .get(process_id)
            .map(|asleep| Subscribed {
                epoch: asleep.epoch.clone(),
                snapshot: asleep.snapshot.clone(),
            })
    }

    /// Older pages need the CLI; a hibernated agent shows none until it
    /// wakes.
    pub(super) fn hibernated_older(&self, process_id: &str) -> Option<OlderPage> {
        self.is_hibernated(process_id).then(|| OlderPage {
            messages: Vec::new(),
            cursor: None,
            archived_messages: Vec::new(),
        })
    }

    fn transition(&self, process_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.hibernation.transitions)
            .entry(process_id.to_owned())
            .or_default()
            .clone()
    }

    /// Wakes a hibernated agent, or waits for one waking or hibernating
    /// now. A failed wake leaves it hibernated, and the caller gets why.
    pub async fn ensure_awake(&self, process_id: &str) -> laravel::Result<()> {
        self.touch(process_id);
        let transition = self.transition(process_id).lock_owned().await;
        let Some(asleep) = lock(&self.hibernation.asleep).get(process_id).cloned() else {
            return Ok(());
        };
        let agents: Arc<Agents> = laravel::resolve::<Agents>().await?.into();
        let process_id = process_id.to_owned();
        // Closing the caller can drop its MCP request during the wake.
        // Keep the lock until the CLI is tracked or stopped.
        laravel::task::spawn(async move {
            let _transition = transition;
            agents.wake(&process_id, &asleep).await
        })
        .await?
    }

    async fn wake(self: &Arc<Self>, process_id: &str, asleep: &Asleep) -> laravel::Result<()> {
        let project_id: Option<String> = db::connection(APP_READ)?
            .query("select project_id from sessions where id = ?")
            .bind(&asleep.session_id)
            .scalar()
            .await?;
        let project_id = project_id.ok_or_else(|| super::not_found(&asleep.session_id))?;
        // Held until the agent is followed, as a launch is, so removing the
        // project waits for the wake or finds it hibernated.
        let _entry = crate::processes::enter(&project_id).await?;
        super::launch::wake(&asleep.session_id).await?;
        if let Err(error) = self.track(&asleep.session_id).await {
            // The CLI runs but can't be followed: stop it, and stay asleep.
            if let Ok(harnesses) = laravel::resolve::<Harnesses>().await
                && let Err(stop) = harnesses.stop(&asleep.session_id).await
            {
                tracing::warn!(%stop, process = process_id, "a woken agent that could not be followed would not stop");
            }
            return Err(error);
        }
        lock(&self.hibernation.asleep).remove(process_id);
        // It's awake either way; a mark left behind only makes a restart
        // wake it on first use.
        if let Err(error) = clear_hibernated(&asleep.session_id).await {
            tracing::warn!(%error, process = process_id, "a woken agent's hibernated mark stayed");
        }
        self.touch(process_id);
        tracing::info!(process = process_id, "a hibernated agent woke");
        Ok(())
    }

    /// Ends a hibernated agent's hibernation without waking it, for a stop
    /// or close: `Some(session_id)` when it was hibernated. Waits for a
    /// hibernate or wake in flight, which the caller must not hold.
    pub(super) async fn end_hibernation(
        &self,
        process_id: &str,
    ) -> laravel::Result<Option<String>> {
        let transition = self.transition(process_id);
        let _transition = transition.lock().await;
        let Some(asleep) = lock(&self.hibernation.asleep).remove(process_id) else {
            return Ok(None);
        };
        clear_hibernated(&asleep.session_id).await?;
        Ok(Some(asleep.session_id))
    }

    /// Forgets what an ended agent's hibernation kept.
    pub(super) fn forget_hibernation(&self, process_id: &str) {
        lock(&self.hibernation.asleep).remove(process_id);
        lock(&self.hibernation.touched).remove(process_id);
        lock(&self.hibernation.transitions).remove(process_id);
    }

    /// A hibernated agent found at start: followed again without a host,
    /// with no conversation to show until it wakes.
    pub(super) fn restore_hibernated(&self, session_id: &str, process_id: &str, harness: &str) {
        lock(&self.processes).insert(process_id.to_owned(), session_id.to_owned());
        lock(&self.sessions).insert(
            session_id.to_owned(),
            Followed {
                process_id: process_id.to_owned(),
                harness: harness.to_owned(),
                epoch: String::new(),
                status_revision: 0,
            },
        );
        lock(&self.hibernation.asleep).insert(
            process_id.to_owned(),
            Asleep {
                session_id: session_id.to_owned(),
                epoch: String::new(),
                snapshot: empty_snapshot(),
            },
        );
    }

    /// One sweep: hibernates every agent idle for `idle` with nothing in
    /// flight.
    async fn sweep_idle(&self, idle: Duration) -> laravel::Result<()> {
        if self.hibernation.sweeping.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let swept = self.sweep_candidates(idle).await;
        self.hibernation.sweeping.store(false, Ordering::Release);
        swept
    }

    async fn sweep_candidates(&self, idle: Duration) -> laravel::Result<()> {
        let rows = db::connection(APP_READ)?
            .query(candidates!(""))
            .select_as::<Candidate>()
            .await?;
        let sockets = laravel::resolve::<crate::socket::Sockets>().await?;
        let idle_ms = i64::try_from(idle.as_millis()).unwrap_or(i64::MAX);
        for row in rows {
            if !supported(&row.harness)
                || self.is_hibernated(&row.process_id)
                || self.session_of(&row.process_id).as_deref() != Some(row.session_id.as_str())
                // Someone has its conversation open.
                || sockets.subscribed(&row.process_id)
            {
                continue;
            }
            let touched = lock(&self.hibernation.touched)
                .get(&row.process_id)
                .copied()
                .unwrap_or(0);
            let updated = row
                .updated_at
                .parse::<Timestamp>()
                .map_or(0, |at| at.as_millisecond());
            if Timestamp::now().as_millisecond() - touched.max(updated) < idle_ms {
                continue;
            }
            if self.is_hibernation_exempt(&row.process_id).await?
                || self.prompt_pending(&row.process_id).await?
            {
                continue;
            }
            // Claude saves a conversation only after its first turn, so one
            // nobody messaged can't resume.
            if row.harness == "claude"
                && !claude_conversation_saved(row.cwd.as_deref(), &row.resume_id)
            {
                continue;
            }
            // A prompt, command or wake under way keeps it awake: it holds
            // one of these, and is touched when it's done.
            let chain = self.send_chain(&row.process_id);
            let Ok(_sending) = chain.try_lock() else {
                continue;
            };
            let transition = self.transition(&row.process_id);
            let Ok(_transition) = transition.try_lock() else {
                continue;
            };
            if let Err(error) = self.hibernate(&row).await {
                tracing::warn!(%error, process = %row.process_id, "an idle agent could not hibernate");
            }
        }
        Ok(())
    }

    /// Stops an idle agent's CLI and keeps its conversation as it is now.
    /// The caller holds its send chain and transition.
    async fn hibernate(&self, row: &Candidate) -> laravel::Result<()> {
        if self.session_of(&row.process_id).is_none() {
            return Ok(());
        }
        let harnesses = laravel::resolve::<Harnesses>().await?;
        let subscribed = harnesses
            .snapshot(&row.session_id)
            .await
            .map_err(super::host_error)?;
        // Decided by the write: only an agent still idle, with nothing
        // asked, running or set, is marked.
        if !mark_hibernated(&row.session_id).await? {
            return Ok(());
        }
        lock(&self.hibernation.asleep).insert(
            row.process_id.clone(),
            Asleep {
                session_id: row.session_id.clone(),
                epoch: subscribed.epoch,
                snapshot: resting(subscribed.snapshot),
            },
        );
        if let Err(error) = harnesses.stop(&row.session_id).await {
            lock(&self.hibernation.asleep).remove(&row.process_id);
            clear_hibernated(&row.session_id).await?;
            return Err(super::host_error(error));
        }
        tracing::info!(process = %row.process_id, harness = %row.harness, "an idle agent hibernated");
        Ok(())
    }
}

/// Marks a session hibernated if its agent is still a candidate, in one
/// guarded statement: `false` when it no longer is.
async fn mark_hibernated(session_id: &str) -> laravel::Result<bool> {
    let marked = db::connection(APP)?
        .query(
            "update sessions set runtime_state =
               json_set(coalesce(runtime_state, '{}'), '$.hibernatedAt', ?)
             where id = ? and exited_at is null and resume_id is not null
               and json_extract(runtime_state, '$.hibernatedAt') is null
               and exists (select 1 from processes where processes.id = sessions.process_id
                 and processes.status = 'running' and processes.activity = 'idle'
                 and processes.background_tasks = 0 and processes.goal_status is null
                 and processes.asking is null)",
        )
        .bind(crate::time::now_iso())
        .bind(session_id)
        .statement()
        .await?;
    Ok(marked.rows_affected() > 0)
}

/// Clears a session's hibernated mark, so a restart doesn't keep it
/// hibernated.
pub(super) async fn clear_hibernated(session_id: &str) -> laravel::Result<()> {
    db::connection(APP)?
        .query(
            "update sessions set runtime_state = json_remove(runtime_state, '$.hibernatedAt')
             where id = ? and json_extract(runtime_state, '$.hibernatedAt') is not null",
        )
        .bind(session_id)
        .statement()
        .await?;
    Ok(())
}

/// A hibernated conversation: idle, with nothing pending or running, as
/// TS's hibernated snapshot was. Older pages wait for the wake.
fn resting(mut snapshot: Snapshot) -> Snapshot {
    snapshot.status = DeliveryStatus::Idle;
    snapshot.status_detail = None;
    snapshot.history_cursor = None;
    snapshot.permissions.clear();
    snapshot.questions.clear();
    snapshot.forms.clear();
    snapshot.tasks.clear();
    snapshot.queue.clear();
    snapshot
}

fn empty_snapshot() -> Snapshot {
    Snapshot {
        revision: 0,
        status: DeliveryStatus::Idle,
        status_detail: None,
        messages: Vec::new(),
        history_cursor: None,
        permissions: Vec::new(),
        questions: Vec::new(),
        forms: Vec::new(),
        usage: None,
        tasks: Vec::new(),
        queue: Vec::new(),
        goal: None,
        controls: Default::default(),
        last_turn_boundary_at: None,
        mcp_failures: Vec::new(),
        history_unavailable: None,
    }
}

/// Whether Claude saved the conversation it would resume: it writes one
/// only after the first turn (TS `claudeConversationSaved`).
fn claude_conversation_saved(cwd: Option<&str>, resume_id: &str) -> bool {
    let environment = crate::hosts::child_environment();
    let config = environment
        .get("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            environment
                .get("HOME")
                .map(|home| Path::new(home).join(".claude"))
        })
        .or_else(|| std::env::home_dir().map(|home| home.join(".claude")));
    let Some(config) = config else {
        return false;
    };
    let root = config.join("projects");
    let name = format!("{resume_id}.jsonl");
    if let Some(cwd) = cwd {
        let directory: String = cwd
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        if root.join(directory).join(&name).exists() {
            return true;
        }
    }
    std::fs::read_dir(&root).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.path().join(&name).exists())
    })
}
