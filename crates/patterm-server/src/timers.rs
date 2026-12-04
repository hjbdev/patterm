//! Timers that call an agent back: after a delay, when watched processes go
//! idle or report, or when a process prints some text. Pending and paused
//! timers are saved, so they outlive a restart; restored ones start once the
//! runtime is reconciled, and an overdue one fires then.
//!
//! A timer's row goes before its callback is sent: a lost acknowledgement
//! must never replay terminal input after a restart, so a crash while
//! sending can lose that one callback instead.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::container::Inject;
use laravel::db;
use laravel::time::Timestamp;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::timers::{Timer, TimerKind, TimerStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::database::{APP, APP_READ};
use crate::events::DataChanged;
use crate::terminals::Terminals;

/// How often idle and report watches look again.
const WATCH_POLL: Duration = Duration::from_millis(500);
/// How often an output watch searches again.
const OUTPUT_POLL: Duration = Duration::from_secs(1);
const MAX_INSTRUCTIONS: usize = 1_024;
const EXCERPT_CHARS: usize = 300;

/// A timer as saved, in the TypeScript server's shape.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    #[serde(flatten)]
    timer: Timer,
    #[serde(default)]
    seen_non_idle_process_ids: Vec<String>,
    /// Report timers: per watched process, the Unix ms from which its
    /// reports count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    report_since: Option<HashMap<String, i64>>,
}

#[derive(Debug)]
struct Entry {
    saved: Saved,
    /// Output watches: the last search, so the next waits its turn.
    searched_at: Option<Instant>,
    searching: bool,
    /// Held while its owner is replaced: it waits, even when due, until
    /// released. Kept in memory only, so a hold that's never released
    /// ends with the server rather than leaving the timer paused.
    held: bool,
    /// Invalidates a check that spans a hold, pause or change of owner.
    version: u64,
}

impl Entry {
    fn is_pending(&self, version: u64) -> bool {
        self.version == version && !self.held && self.saved.timer.status == TimerStatus::Pending
    }
}

#[derive(Debug, Default)]
struct State {
    /// In the order they were set.
    timers: Vec<Entry>,
    /// When each agent last gave another work, by `from>to`, oldest first.
    instructions: Vec<(String, i64)>,
}

#[derive(Debug)]
pub struct Timers {
    state: Mutex<State>,
    /// Serialises timer mutations through their durable write and in-memory update.
    writes: Arc<tokio::sync::Mutex<()>>,
    wake: Notify,
    active: AtomicBool,
    started_at: i64,
}

impl Default for Timers {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            writes: Arc::new(tokio::sync::Mutex::const_new(())),
            wake: Notify::new(),
            active: AtomicBool::new(false),
            started_at: now_ms(),
        }
    }
}

/// What a process's output holds now, for `wait_for_pattern`.
#[derive(Clone, Debug)]
pub enum OutputState {
    Matched {
        process_id: String,
        line: String,
    },
    /// It ended without printing the text.
    Exited {
        process_id: String,
        status: String,
        exit_code: Option<i64>,
    },
    Missing,
    Waiting {
        process_id: String,
        name: String,
    },
}

/// What a watched process did, for a callback.
#[derive(Clone, Debug)]
enum Watched {
    Missing {
        process_id: String,
    },
    Exited {
        process_id: String,
        name: String,
        status: String,
        exit_code: Option<i64>,
    },
    Matched {
        process_id: String,
        name: String,
        line: String,
    },
    /// `idle`, `failed`, `working` or `not_started`.
    Activity {
        process_id: String,
        name: String,
        reason: &'static str,
        activity: String,
        satisfied: bool,
    },
    Reported {
        process_id: String,
        name: String,
        status: String,
        excerpt: String,
        at: String,
    },
    Messaged {
        process_id: String,
        name: String,
        excerpt: String,
        at: String,
    },
    Waiting {
        process_id: String,
        name: String,
        activity: String,
    },
}

impl Watched {
    fn satisfied(&self) -> bool {
        match self {
            Self::Activity { satisfied, .. } => *satisfied,
            Self::Waiting { .. } => false,
            _ => true,
        }
    }
}

/// Report timers a delivery satisfies, taken so their callbacks can travel
/// with it.
#[derive(Debug, Default)]
pub struct TakenCallbacks {
    pub texts: Vec<String>,
    taken: Vec<Saved>,
}

#[derive(Clone, Debug, db::FromRow)]
struct WatchedRow {
    id: String,
    status: String,
    activity: String,
    created_at: String,
    updated_at: String,
    exit_code: Option<i64>,
    name: String,
}

/// A message from a watched process to a timer's owner, counted as sent.
#[derive(Clone, Copy, Debug)]
pub struct Message<'a> {
    pub from_process_id: &'a str,
    pub body: &'a str,
}

pub struct ReportWatch<'a> {
    pub project_id: &'a str,
    pub processes: Vec<String>,
}

impl Timers {
    /// Loads saved timers. They start with [`Timers::activate`].
    pub async fn restore(&self) -> laravel::Result<()> {
        let rows: Vec<(String, String)> = db::connection(APP_READ)?
            .query("select id, record from runtime_timers")
            .select_as()
            .await?;
        let mut restored = Vec::new();
        for (id, record) in rows {
            let saved = match serde_json::from_str::<Saved>(&record) {
                Ok(saved) => saved,
                Err(error) => {
                    tracing::warn!(timer_id = id, %error, "a saved timer is unreadable; dropping it");
                    forget(&id).await?;
                    continue;
                }
            };
            let timer = &saved.timer;
            // A watcher with nothing to watch and no deadline never fires.
            if timer.kind != TimerKind::Delay
                && timer.watched.is_empty()
                && timer.fires_at_unix_ms.is_none()
                && timer.paused_remaining_ms.is_none()
            {
                forget(&id).await?;
                continue;
            }
            restored.push(entry(saved));
        }
        restored.sort_by_key(|entry| entry.saved.timer.created_at_unix_ms);
        lock(&self.state).timers = restored;
        Ok(())
    }

    /// Starts timers once the runtime is reconciled, so restored watchers
    /// see the processes as they are.
    pub fn activate(&self) {
        self.active.store(true, Ordering::Relaxed);
        self.wake.notify_one();
    }

    fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    pub fn list(&self) -> Vec<Timer> {
        lock(&self.state)
            .timers
            .iter()
            .map(|entry| entry.saved.timer.clone())
            .collect()
    }

    pub fn find(&self, timer_id: &str) -> Option<Timer> {
        lock(&self.state)
            .timers
            .iter()
            .find(|entry| entry.saved.timer.id == timer_id)
            .map(|entry| entry.saved.timer.clone())
    }

    pub async fn set_delay(
        &self,
        seconds: f64,
        owner_process_id: Option<String>,
        body: String,
        label: Option<String>,
    ) -> laravel::Result<Timer> {
        let now = now_ms();
        let delay = (seconds.max(0.0) * 1000.0) as i64;
        let saved = new_timer(
            TimerKind::Delay,
            owner_process_id,
            Vec::new(),
            body,
            label,
            Some(now + delay),
            now,
        );
        self.register(saved, None).await?.ok_or_else(owner_gone)
    }

    /// `idle_any` or `idle_all`.
    pub async fn set_idle(
        &self,
        kind: TimerKind,
        watched: Vec<String>,
        owner_process_id: Option<String>,
        body: String,
        max_wait_seconds: Option<f64>,
        label: Option<String>,
    ) -> laravel::Result<Timer> {
        let now = now_ms();
        let saved = new_timer(
            kind,
            owner_process_id,
            watched,
            body,
            label,
            deadline(now, max_wait_seconds),
            now,
        );
        self.register(saved, None).await?.ok_or_else(owner_gone)
    }

    /// `report_any` or `report_all`. A timer the watched processes have
    /// already answered, such as by a fast child that reported before its
    /// parent set it, isn't set: its callback text comes back instead, so
    /// the caller reads the result now rather than in a later wake.
    pub async fn set_report(
        &self,
        kind: TimerKind,
        watch: ReportWatch<'_>,
        owner_process_id: Option<String>,
        body: String,
        max_wait_seconds: Option<f64>,
        label: Option<String>,
    ) -> laravel::Result<(Timer, Option<String>)> {
        let ReportWatch {
            project_id,
            processes: watched,
        } = watch;
        let now = now_ms();
        let mut report_since = HashMap::new();
        for process_id in watched.iter().filter(|watched| !watched.contains(':')) {
            let cutoff = self
                .report_cutoff(owner_process_id.as_deref(), process_id, now)
                .await?;
            report_since.insert(process_id.clone(), cutoff);
        }
        let mut saved = new_timer(
            kind,
            owner_process_id,
            watched,
            body,
            label,
            deadline(now, max_wait_seconds),
            now,
        );
        saved.report_since = Some(report_since);
        if self.active() && !saved.timer.watched.is_empty() {
            let states = report_states(&saved, None).await?;
            if satisfied(kind, &states) {
                let text = callback_text(&saved, Trigger::Condition, &states).await?;
                return Ok((saved.timer, Some(text)));
            }
        }
        let timer = self
            .register(saved, Some(project_id))
            .await?
            .ok_or_else(owner_gone)?;
        Ok((timer, None))
    }

    /// Waits for literal text in a process's output, or for it to end
    /// without printing it. The owner gets one callback either way.
    pub async fn set_output(
        &self,
        process_id: String,
        pattern: String,
        owner_process_id: String,
        body: String,
        max_wait_seconds: Option<f64>,
        label: Option<String>,
    ) -> laravel::Result<Timer> {
        let now = now_ms();
        let mut saved = new_timer(
            TimerKind::Output,
            Some(owner_process_id),
            vec![process_id],
            body,
            label,
            deadline(now, max_wait_seconds),
            now,
        );
        saved.timer.pattern = Some(pattern);
        self.register(saved, None).await?.ok_or_else(owner_gone)
    }

    /// Records that one agent gave another work, such as a follow-up
    /// message. Reports the recipient makes from then on answer the
    /// sender's report timers, even one set after the report.
    pub fn note_instruction(&self, from_process_id: &str, to_process_id: &str) {
        let key = format!("{from_process_id}>{to_process_id}");
        let mut state = lock(&self.state);
        state.instructions.retain(|(noted, _)| *noted != key);
        state.instructions.push((key, now_ms()));
        let excess = state.instructions.len().saturating_sub(MAX_INSTRUCTIONS);
        state.instructions.drain(..excess);
    }

    /// Takes the owner's report timers that a report just recorded, or a
    /// message about to be sent, satisfies, and returns their callbacks, so
    /// the owner wakes once, with that delivery. `message` counts as sent.
    pub async fn take_report_callbacks(
        &self,
        owner_process_id: &str,
        message: Option<Message<'_>>,
    ) -> laravel::Result<TakenCallbacks> {
        let mut taken = TakenCallbacks::default();
        if !self.active() {
            return Ok(taken);
        }
        let candidates: Vec<(Saved, u64)> = lock(&self.state)
            .timers
            .iter()
            .filter(|entry| {
                let saved = &entry.saved;
                saved.timer.owner_process_id.as_deref() == Some(owner_process_id)
                    && entry.is_pending(entry.version)
                    && matches!(
                        saved.timer.kind,
                        TimerKind::ReportAny | TimerKind::ReportAll
                    )
                    && !saved.timer.watched.is_empty()
            })
            .map(|entry| (entry.saved.clone(), entry.version))
            .collect();
        for (saved, version) in candidates {
            let states = report_states(&saved, message).await?;
            if !satisfied(saved.timer.kind, &states) {
                continue;
            }
            if let Some(consumed) = self
                .remove_if(&saved.timer.id, |entry| entry.is_pending(version))
                .await?
            {
                taken
                    .texts
                    .push(callback_text(&saved, Trigger::Condition, &states).await?);
                taken.taken.push(consumed);
            }
        }
        Ok(taken)
    }

    /// Puts back timers taken for a delivery that failed.
    pub async fn restore_taken(&self, taken: TakenCallbacks) -> laravel::Result<()> {
        for saved in taken.taken {
            let _ = self.register(saved, None).await?;
        }
        Ok(())
    }

    pub async fn cancel(&self, timer_id: &str) -> laravel::Result<()> {
        self.remove(timer_id).await?;
        Ok(())
    }

    /// Holds timer mutations while a project's owner timers are deleted in
    /// the caller's APP transaction and then cleared from memory.
    pub(crate) async fn lock_removal(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.writes).lock_owned().await
    }

    /// Deletes the durable timers those processes own inside the caller's APP
    /// transaction, returning their IDs for the in-memory cleanup after the
    /// transaction commits. The rows must go while the process IDs exist.
    pub(crate) async fn delete_owned(
        &self,
        process_ids: &[String],
    ) -> laravel::Result<Vec<String>> {
        if process_ids.is_empty() {
            return Ok(Vec::new());
        }
        let owners = serde_json::to_string(process_ids)?;
        let ids: Vec<String> = db::connection(APP)?
            .query(
                "select id from runtime_timers
                 where json_extract(record, '$.ownerProcessId') in (select value from json_each(?))",
            )
            .bind(&owners)
            .select_as()
            .await?;
        db::connection(APP)?
            .query(
                "delete from runtime_timers
                 where json_extract(record, '$.ownerProcessId') in (select value from json_each(?))",
            )
            .bind(&owners)
            .statement()
            .await?;
        Ok(ids)
    }

    /// Forgets the timers whose transaction committed, under the same state
    /// lock as every other timer mutation. Unrelated owners stay.
    pub(crate) async fn finish_removal(
        &self,
        timer_ids: &[String],
        process_ids: &[String],
    ) -> laravel::Result<()> {
        let mut state = lock(&self.state);
        state.instructions.retain(|(key, _)| {
            key.split_once('>')
                .is_none_or(|(from, to)| !process_ids.iter().any(|id| id == from || id == to))
        });
        state.timers.retain(|entry| {
            !timer_ids.contains(&entry.saved.timer.id)
                && !entry
                    .saved
                    .timer
                    .owner_process_id
                    .as_ref()
                    .is_some_and(|owner| process_ids.contains(owner))
        });
        Ok(())
    }

    /// Cancels the timers a set of processes owns, and forgets their
    /// instructions, as when their project goes.
    pub async fn cancel_owned_by(&self, process_ids: &[String]) -> laravel::Result<()> {
        let owned: Vec<String> = {
            let mut state = lock(&self.state);
            state.instructions.retain(|(key, _)| {
                key.split_once('>')
                    .is_none_or(|(from, to)| !process_ids.iter().any(|id| id == from || id == to))
            });
            state
                .timers
                .iter()
                .filter(|entry| {
                    entry
                        .saved
                        .timer
                        .owner_process_id
                        .as_ref()
                        .is_some_and(|owner| process_ids.contains(owner))
                })
                .map(|entry| entry.saved.timer.id.clone())
                .collect()
        };
        for id in owned {
            self.remove_if(&id, |entry| {
                entry
                    .saved
                    .timer
                    .owner_process_id
                    .as_ref()
                    .is_some_and(|owner| process_ids.contains(owner))
            })
            .await?;
        }
        Ok(())
    }

    /// Quit: every timer goes.
    pub async fn cancel_all(&self) -> laravel::Result<()> {
        let _writing = self.writes.lock().await;
        db::connection(APP)?
            .query("delete from runtime_timers")
            .statement()
            .await?;
        let had = {
            let mut state = lock(&self.state);
            state.instructions.clear();
            !std::mem::take(&mut state.timers).is_empty()
        };
        drop(_writing);
        if had {
            changed().await?;
        }
        Ok(())
    }

    /// Holds a process's timers while it is replaced, so none
    /// fires into the gap. Returns the IDs to release once the replacement
    /// owns them. A hold isn't a pause: it isn't saved, and the user's own
    /// pauses and resumes still apply.
    pub async fn hold_owner(&self, process_id: &str) -> laravel::Result<Vec<String>> {
        let _writing = self.writes.lock().await;
        Ok(lock(&self.state)
            .timers
            .iter_mut()
            .filter(|entry| {
                entry.saved.timer.owner_process_id.as_deref() == Some(process_id) && !entry.held
            })
            .map(|entry| {
                entry.held = true;
                entry.version += 1;
                entry.saved.timer.id.clone()
            })
            .collect())
    }

    /// Releases timers [`Timers::hold_owner`] held. One that came due
    /// meanwhile fires now.
    pub async fn release(&self, timer_ids: &[String]) -> laravel::Result<()> {
        {
            let _writing = self.writes.lock().await;
            let mut state = lock(&self.state);
            for entry in &mut state.timers {
                if entry.held && timer_ids.contains(&entry.saved.timer.id) {
                    entry.held = false;
                    entry.version += 1;
                }
            }
        }
        self.wake.notify_one();
        Ok(())
    }

    /// Which of `timer_ids` are output watches. They end with their owner,
    /// so a failed replacement keeps them held rather than letting the
    /// next poll cancel them.
    pub fn output_watch_ids(&self, timer_ids: &[String]) -> Vec<String> {
        lock(&self.state)
            .timers
            .iter()
            .filter(|entry| {
                entry.saved.timer.kind == TimerKind::Output
                    && timer_ids.contains(&entry.saved.timer.id)
            })
            .map(|entry| entry.saved.timer.id.clone())
            .collect()
    }

    /// Releases holds still owned by one of `owners` without changing the
    /// timers' own pause state. Returns the IDs released.
    pub async fn release_owned(
        &self,
        timer_ids: &[String],
        owners: &[String],
    ) -> laravel::Result<Vec<String>> {
        let _writing = self.writes.lock().await;
        let mut released = Vec::new();
        {
            let mut state = lock(&self.state);
            for entry in &mut state.timers {
                let timer = &entry.saved.timer;
                if entry.held
                    && timer_ids.contains(&timer.id)
                    && timer
                        .owner_process_id
                        .as_ref()
                        .is_some_and(|owner| owners.contains(owner))
                {
                    entry.held = false;
                    entry.version += 1;
                    released.push(timer.id.clone());
                }
            }
        }
        if !released.is_empty() {
            self.wake.notify_one();
        }
        Ok(released)
    }

    /// Ends every output watch still owned by one of `owners`, including a
    /// user-paused one, when its process is explicitly stopped or closed.
    /// The mutation lock keeps a concurrent retry from adopting it; the
    /// owner and kind are rechecked there. Returns the IDs removed.
    pub async fn discard_output_owned(&self, owners: &[String]) -> laravel::Result<Vec<String>> {
        let writing = self.writes.lock().await;
        let ids: Vec<String> = lock(&self.state)
            .timers
            .iter()
            .filter(|entry| {
                entry.saved.timer.kind == TimerKind::Output
                    && entry
                        .saved
                        .timer
                        .owner_process_id
                        .as_ref()
                        .is_some_and(|owner| owners.contains(owner))
            })
            .map(|entry| entry.saved.timer.id.clone())
            .collect();
        if ids.is_empty() {
            return Ok(ids);
        }
        db::connection(APP)?
            .query("delete from runtime_timers where id in (select value from json_each(?))")
            .bind(serde_json::to_string(&ids)?)
            .statement()
            .await?;
        lock(&self.state)
            .timers
            .retain(|entry| !ids.contains(&entry.saved.timer.id));
        drop(writing);
        changed().await?;
        Ok(ids)
    }

    /// Reassigns existing timers only while the replacement session is live.
    pub async fn transfer_owner(
        &self,
        from: &[String],
        to: &str,
        session_id: &str,
    ) -> laravel::Result<()> {
        let writing = self.writes.lock().await;
        let candidates: Vec<(String, String)> = lock(&self.state)
            .timers
            .iter()
            .filter_map(|entry| {
                let timer = &entry.saved.timer;
                let owner = timer.owner_process_id.as_ref()?;
                (owner != to && from.contains(owner)).then(|| (timer.id.clone(), owner.clone()))
            })
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }
        let moved = db::connection(APP)?
            .transaction(async |tx| {
                let live: Option<i64> = tx.query(
                    "select 1 from sessions join processes on processes.id = sessions.process_id
                     where sessions.id = ? and sessions.process_id = ?
                       and sessions.exited_at is null and processes.status = 'running'",
                )
                .bind(session_id)
                .bind(to)
                .scalar()
                .await?;
                let mut moved = Vec::new();
                if live.is_some() {
                    for (id, owner) in &candidates {
                        let result = tx.query(
                            "update runtime_timers set record = json_set(record, '$.ownerProcessId', ?)
                             where id = ? and json_extract(record, '$.ownerProcessId') = ?",
                        )
                        .bind(to)
                        .bind(id)
                        .bind(owner)
                        .statement()
                        .await?;
                        if result.rows_affected() > 0 {
                            moved.push(id);
                        }
                    }
                }
                Ok(moved)
            })
            .await?;
        for entry in &mut lock(&self.state).timers {
            if moved.contains(&&entry.saved.timer.id) {
                entry.saved.timer.owner_process_id = Some(to.to_owned());
                entry.version += 1;
            }
        }
        drop(writing);
        if !moved.is_empty() {
            self.wake.notify_one();
            changed().await?;
        }
        Ok(())
    }

    pub async fn pause(&self, timer_id: &str) -> laravel::Result<()> {
        let changed_status = self
            .edit(timer_id, |saved| {
                let timer = &mut saved.timer;
                if timer.status == TimerStatus::Paused {
                    return false;
                }
                if let Some(fires_at) = timer.fires_at_unix_ms {
                    timer.paused_remaining_ms = Some((fires_at - now_ms()).max(0));
                }
                timer.status = TimerStatus::Paused;
                true
            })
            .await?;
        if changed_status {
            self.wake.notify_one();
            changed().await?;
        }
        Ok(())
    }

    pub async fn resume(&self, timer_id: &str) -> laravel::Result<()> {
        let changed_status = self
            .edit(timer_id, |saved| {
                let timer = &mut saved.timer;
                if timer.status == TimerStatus::Pending {
                    return false;
                }
                timer.status = TimerStatus::Pending;
                if let Some(remaining) = timer.paused_remaining_ms.take() {
                    timer.fires_at_unix_ms = Some(now_ms() + remaining);
                }
                true
            })
            .await?;
        if changed_status {
            self.wake.notify_one();
            changed().await?;
        }
        Ok(())
    }

    /// Searches what the process printed that its terminal keeps,
    /// scrollback included, so text from before a watch began counts.
    pub async fn output_state(
        &self,
        process_id: &str,
        pattern: &str,
    ) -> laravel::Result<OutputState> {
        let Some(row) = watched_process(process_id).await? else {
            return Ok(OutputState::Missing);
        };
        let (id, name) = (row.id.clone(), row.name.clone());
        Ok(match output_watched(row, pattern).await? {
            Some(Watched::Matched {
                process_id, line, ..
            }) => OutputState::Matched { process_id, line },
            Some(Watched::Exited {
                process_id,
                status,
                exit_code,
                ..
            }) => OutputState::Exited {
                process_id,
                status,
                exit_code,
            },
            _ => OutputState::Waiting {
                process_id: id,
                name,
            },
        })
    }

    /// Fires timers as they come due or their conditions hold. Runs for the
    /// server's life; nothing fires until [`Timers::activate`].
    pub async fn run(timers: Inject<Self>) {
        loop {
            let next = if timers.active() {
                if let Err(error) = timers.tick().await {
                    tracing::warn!(%error, "checking timers failed");
                }
                timers.next_wake()
            } else {
                None
            };
            match next {
                Some(at) => {
                    tokio::select! {
                        () = timers.wake.notified() => {}
                        () = tokio::time::sleep_until(at) => {}
                    }
                }
                None => timers.wake.notified().await,
            }
        }
    }

    /// When the loop next has work: the soonest deadline, or the next poll
    /// while a watch waits.
    fn next_wake(&self) -> Option<Instant> {
        let state = lock(&self.state);
        let now_unix = now_ms();
        let now = Instant::now();
        state
            .timers
            .iter()
            .filter(|entry| entry.saved.timer.status == TimerStatus::Pending && !entry.held)
            .filter_map(|entry| {
                let timer = &entry.saved.timer;
                let due = timer.fires_at_unix_ms.map(|at| {
                    now + Duration::from_millis(u64::try_from(at - now_unix).unwrap_or(0))
                });
                let poll = match timer.kind {
                    TimerKind::Delay => None,
                    TimerKind::Output => Some(entry.searched_at.map_or(now, |at| at + OUTPUT_POLL)),
                    _ => Some(now + WATCH_POLL),
                };
                due.into_iter().chain(poll).min()
            })
            .min()
    }

    async fn tick(&self) -> laravel::Result<()> {
        let now = now_ms();
        let pending: Vec<(Saved, u64, bool)> = {
            let mut state = lock(&self.state);
            let instant = Instant::now();
            state
                .timers
                .iter_mut()
                .filter(|entry| entry.saved.timer.status == TimerStatus::Pending && !entry.held)
                .map(|entry| {
                    // Output watches search each second, never overlapping.
                    let search = entry.saved.timer.kind == TimerKind::Output
                        && !entry.searching
                        && entry
                            .searched_at
                            .is_none_or(|at| instant >= at + OUTPUT_POLL);
                    if search {
                        entry.searching = true;
                        entry.searched_at = Some(instant);
                    }
                    (entry.saved.clone(), entry.version, search)
                })
                .collect()
        };
        for (saved, version, search) in pending {
            let id = saved.timer.id.clone();
            let result = self.check(saved, version, search, now).await;
            if search
                && let Some(entry) = lock(&self.state)
                    .timers
                    .iter_mut()
                    .find(|entry| entry.saved.timer.id == id)
            {
                entry.searching = false;
            }
            if let Err(error) = result {
                tracing::warn!(timer_id = id, %error, "checking a timer failed");
            }
        }
        Ok(())
    }

    async fn check(
        &self,
        mut saved: Saved,
        version: u64,
        search: bool,
        now: i64,
    ) -> laravel::Result<()> {
        let kind = saved.timer.kind;
        if saved.timer.fires_at_unix_ms.is_some_and(|at| at <= now) {
            return self.fire(saved, version, Trigger::Timeout, None).await;
        }
        match kind {
            TimerKind::Delay => Ok(()),
            TimerKind::IdleAny | TimerKind::IdleAll => {
                if saved.timer.watched.is_empty() {
                    return Ok(());
                }
                let before = saved.seen_non_idle_process_ids.len();
                let states = idle_states(&mut saved).await?;
                if saved.seen_non_idle_process_ids.len() != before {
                    self.update_seen(&saved).await?;
                }
                if satisfied(kind, &states) {
                    self.fire(saved, version, Trigger::Condition, Some(states))
                        .await?;
                }
                Ok(())
            }
            TimerKind::ReportAny | TimerKind::ReportAll => {
                if saved.timer.watched.is_empty() {
                    return Ok(());
                }
                let states = report_states(&saved, None).await?;
                if satisfied(kind, &states) {
                    self.fire(saved, version, Trigger::Condition, Some(states))
                        .await?;
                }
                Ok(())
            }
            TimerKind::Output => {
                if !search {
                    return Ok(());
                }
                if self.cancel_if_owner_gone(&saved, version).await? {
                    return Ok(());
                }
                let (Some(target), Some(pattern)) =
                    (saved.timer.watched.first(), &saved.timer.pattern)
                else {
                    return Ok(());
                };
                let state = match watched_process(target).await? {
                    None => Some(Watched::Missing {
                        process_id: target.clone(),
                    }),
                    Some(row) => output_watched(row, pattern).await?,
                };
                if let Some(state) = state {
                    self.fire(saved, version, Trigger::Condition, Some(vec![state]))
                        .await?;
                }
                Ok(())
            }
        }
    }

    /// An output watch can wait indefinitely, so it ends with the agent
    /// that set it rather than calling back a closed one.
    async fn cancel_if_owner_gone(&self, saved: &Saved, version: u64) -> laravel::Result<bool> {
        let Some(owner) = saved.timer.owner_process_id.as_deref() else {
            return Ok(false);
        };
        if saved.timer.kind != TimerKind::Output {
            return Ok(false);
        }
        let running = watched_process(owner)
            .await?
            .is_some_and(|row| row.status == "running");
        if running {
            return Ok(false);
        }
        // The check took a moment: a timer moved to another owner, held for
        // a replacement or paused meanwhile stays.
        self.remove_if(&saved.timer.id, |entry| {
            entry.saved.timer.owner_process_id.as_deref() == Some(owner)
                && entry.is_pending(version)
        })
        .await?;
        Ok(true)
    }

    async fn fire(
        &self,
        saved: Saved,
        version: u64,
        trigger: Trigger,
        states: Option<Vec<Watched>>,
    ) -> laravel::Result<()> {
        if !self.active() || self.cancel_if_owner_gone(&saved, version).await? {
            return Ok(());
        }
        let states = match states {
            Some(states) => states,
            None => current_states(&saved).await?,
        };
        let text = callback_text(&saved, trigger, &states).await?;
        let Some(consumed) = self
            .remove_if(&saved.timer.id, |entry| entry.is_pending(version))
            .await?
        else {
            return Ok(());
        };
        if let Some(owner) = &consumed.timer.owner_process_id
            && !text.is_empty()
        {
            let terminals = laravel::resolve::<Terminals>().await?;
            if let Err(error) =
                crate::processes::send_input(&terminals, owner, "text", &text, true).await
            {
                tracing::warn!(timer_id = saved.timer.id, process_id = owner, %error, "a timer callback could not be sent");
            }
        }
        Ok(())
    }

    async fn register(
        &self,
        saved: Saved,
        watch_project: Option<&str>,
    ) -> laravel::Result<Option<Timer>> {
        let timer = saved.timer.clone();
        let written = {
            let _writing = self.writes.lock().await;
            let remote_hosts: Vec<_> = timer
                .watched
                .iter()
                .filter_map(|process_id| process_id.split_once(':').map(|(host_id, _)| host_id))
                .collect();
            let written =
                if let Some(project_id) = watch_project.filter(|_| !remote_hosts.is_empty()) {
                    db::transaction(async |_| {
                        for host_id in remote_hosts {
                            crate::cross_host::remote_project_on(APP, host_id, project_id).await?;
                        }
                        persist_guarded(&saved).await
                    })
                    .await?
                } else {
                    persist_guarded(&saved).await?
                };
            if written {
                lock(&self.state).timers.push(entry(saved));
            }
            written
        };
        if !written {
            return Ok(None);
        }
        self.wake.notify_one();
        changed().await?;
        Ok(Some(timer))
    }

    async fn remove(&self, timer_id: &str) -> laravel::Result<()> {
        self.remove_if(timer_id, |_| true).await?;
        Ok(())
    }

    /// Rechecks the timer under the write lock before committing its removal.
    async fn remove_if(
        &self,
        timer_id: &str,
        matches: impl FnOnce(&Entry) -> bool,
    ) -> laravel::Result<Option<Saved>> {
        let writing = self.writes.lock().await;
        let index = lock(&self.state)
            .timers
            .iter()
            .position(|entry| entry.saved.timer.id == timer_id);
        let Some(index) = index else {
            return Ok(None);
        };
        if !matches(&lock(&self.state).timers[index]) {
            return Ok(None);
        }
        forget(timer_id).await?;
        let removed = lock(&self.state).timers.remove(index).saved;
        drop(writing);
        changed().await?;
        Ok(Some(removed))
    }

    async fn edit(
        &self,
        timer_id: &str,
        apply: impl FnOnce(&mut Saved) -> bool,
    ) -> laravel::Result<bool> {
        let _writing = self.writes.lock().await;
        let current = lock(&self.state)
            .timers
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.saved.timer.id == timer_id)
            .map(|(index, entry)| (index, entry.saved.clone()));
        let Some((index, mut saved)) = current else {
            return Ok(false);
        };
        if !apply(&mut saved) {
            return Ok(false);
        }
        if !update_guarded(&saved).await? {
            // The row or its owner is gone. Drop the stale memory entry so a
            // retry or restart cannot adopt it, and report only a real change.
            let removed = {
                let mut state = lock(&self.state);
                let before = state.timers.len();
                state
                    .timers
                    .retain(|entry| entry.saved.timer.id != timer_id);
                state.timers.len() != before
            };
            if removed {
                changed().await?;
            }
            return Ok(false);
        }
        let entry = &mut lock(&self.state).timers[index];
        // Idle observations do not invalidate the check that recorded them.
        if entry.saved.timer.status != saved.timer.status {
            entry.version += 1;
        }
        entry.saved = saved;
        Ok(true)
    }

    async fn update_seen(&self, saved: &Saved) -> laravel::Result<()> {
        self.edit(&saved.timer.id, |current| {
            let before = current.seen_non_idle_process_ids.len();
            for id in &saved.seen_non_idle_process_ids {
                if !current.seen_non_idle_process_ids.contains(id) {
                    current.seen_non_idle_process_ids.push(id.clone());
                }
            }
            current.seen_non_idle_process_ids.len() != before
        })
        .await?;
        Ok(())
    }

    /// Reports count from when the owner last gave the process work: its
    /// spawn or a message. A child spawned before this server started may
    /// have had follow-ups it never saw, so without a noted message it
    /// counts from the timer itself.
    async fn report_cutoff(
        &self,
        owner: Option<&str>,
        process_id: &str,
        created_at: i64,
    ) -> laravel::Result<i64> {
        let Some(owner) = owner else {
            return Ok(created_at);
        };
        let noted = lock(&self.state)
            .instructions
            .iter()
            .find(|(key, _)| *key == format!("{owner}>{process_id}"))
            .map(|(_, at)| *at);
        let spawned: Option<String> = db::connection(APP_READ)?
            .query(
                "select created_at from processes
                 where (id = ? or pty_process_id = ?) and parent_process_id = ?
                 order by status = 'running' desc limit 1",
            )
            .bind(process_id)
            .bind(process_id)
            .bind(owner)
            .scalar()
            .await?;
        let spawned = spawned
            .as_deref()
            .and_then(unix_ms)
            .filter(|spawned| *spawned >= self.started_at);
        Ok(match noted.into_iter().chain(spawned).max() {
            Some(known) if known < created_at => known,
            _ => created_at,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trigger {
    Condition,
    Timeout,
}

fn entry(saved: Saved) -> Entry {
    Entry {
        saved,
        searched_at: None,
        searching: false,
        held: false,
        version: 0,
    }
}

fn new_timer(
    kind: TimerKind,
    owner_process_id: Option<String>,
    watched: Vec<String>,
    body: String,
    label: Option<String>,
    fires_at_unix_ms: Option<i64>,
    now: i64,
) -> Saved {
    let id = laravel::str::uuid().to_string().replace('-', "");
    Saved {
        timer: Timer {
            id: format!("timer_{}", &id[..12]),
            kind,
            status: TimerStatus::Pending,
            owner_process_id,
            watched,
            pattern: None,
            body,
            label: label
                .map(|label| label.trim().to_owned())
                .filter(|label| !label.is_empty()),
            fires_at_unix_ms,
            paused_remaining_ms: None,
            created_at_unix_ms: now,
        },
        seen_non_idle_process_ids: Vec::new(),
        report_since: None,
    }
}

/// A rescue deadline, when one was asked for.
fn deadline(now: i64, max_wait_seconds: Option<f64>) -> Option<i64> {
    max_wait_seconds
        .filter(|seconds| *seconds > 0.0)
        .map(|seconds| now + (seconds * 1000.0) as i64)
}

fn satisfied(kind: TimerKind, states: &[Watched]) -> bool {
    match kind {
        TimerKind::IdleAny | TimerKind::ReportAny => states.iter().any(Watched::satisfied),
        _ => states.iter().all(Watched::satisfied),
    }
}

/// The watched processes' states when a deadline fired.
async fn current_states(saved: &Saved) -> laravel::Result<Vec<Watched>> {
    match saved.timer.kind {
        TimerKind::IdleAny | TimerKind::IdleAll => idle_states(&mut saved.clone()).await,
        TimerKind::ReportAny | TimerKind::ReportAll => report_states(saved, None).await,
        _ => Ok(Vec::new()),
    }
}

async fn idle_states(saved: &mut Saved) -> laravel::Result<Vec<Watched>> {
    let mut states = Vec::new();
    for process_id in saved.timer.watched.clone() {
        let Some(row) = watched_process(&process_id).await? else {
            states.push(Watched::Missing { process_id });
            continue;
        };
        if row.status != "running" {
            states.push(Watched::Exited {
                process_id: row.id,
                name: row.name,
                status: row.status,
                exit_code: None,
            });
            continue;
        }
        // An Integrated turn that ended with an error has ended too.
        let (reason, satisfied) = if row.activity == "error" {
            ("failed", true)
        } else if row.activity != "idle" {
            if !saved.seen_non_idle_process_ids.contains(&row.id) {
                saved.seen_non_idle_process_ids.push(row.id.clone());
            }
            ("working", false)
        } else if saved.seen_non_idle_process_ids.contains(&row.id)
            || row.updated_at != row.created_at
        {
            ("idle", true)
        } else {
            ("not_started", false)
        };
        states.push(Watched::Activity {
            process_id: row.id,
            name: row.name,
            reason,
            activity: row.activity,
            satisfied,
        });
    }
    Ok(states)
}

async fn report_states(
    saved: &Saved,
    message: Option<Message<'_>>,
) -> laravel::Result<Vec<Watched>> {
    let mut states = Vec::new();
    for process_id in &saved.timer.watched {
        states.push(report_state(saved, process_id, message).await?);
    }
    Ok(states)
}

/// An agent on a paired host, stored as `host_<uuid>:process_id`, answers
/// a report timer only by messaging its owner. Its exit isn't seen here, so
/// only the message or the rescue timeout fires the timer. A host no longer
/// paired counts as missing.
async fn remote_report_state(saved: &Saved, address: &str) -> laravel::Result<Watched> {
    let peer = match address.split_once(':') {
        Some((host_id, process_id)) => crate::pairing::hosts::peer(host_id)
            .await?
            .map(|peer| (peer, process_id)),
        None => None,
    };
    let Some((peer, process_id)) = peer else {
        return Ok(Watched::Missing {
            process_id: address.to_owned(),
        });
    };
    let label = format!("{}:{process_id}", peer.name);
    let timer = &saved.timer;
    #[derive(db::FromRow)]
    struct Event {
        metadata: String,
        created_at: String,
    }
    let event = db::connection(APP_READ)?
        .query(
            "select metadata, created_at from timeline_events
             where event_type = 'message.received' and created_at >= ?
               and json_extract(metadata, '$.from_host_id') = ?
               and json_extract(metadata, '$.from_process_id') = ?
               and json_extract(metadata, '$.to_process_id') = ?
               and json_extract(metadata, '$.delivery') is null
             order by created_at asc limit 1",
        )
        .bind(iso_ms(timer.created_at_unix_ms))
        .bind(&peer.host_id)
        .bind(process_id)
        .bind(timer.owner_process_id.as_deref().unwrap_or(""))
        .select_one_as::<Event>()
        .await?;
    Ok(match event {
        Some(event) => {
            let metadata: Value = serde_json::from_str(&event.metadata).unwrap_or(Value::Null);
            Watched::Messaged {
                process_id: label.clone(),
                name: label,
                excerpt: excerpt(metadata["body"].as_str().unwrap_or_default()),
                at: event.created_at,
            }
        }
        None => Watched::Waiting {
            process_id: label.clone(),
            name: label,
            activity: "remote".to_owned(),
        },
    })
}

/// A report since the owner last gave the process work, or a message to
/// the owner since the timer started. Messages count so agents outside the
/// owner's tree, which can't report to it, can still answer.
async fn report_state(
    saved: &Saved,
    process_id: &str,
    message: Option<Message<'_>>,
) -> laravel::Result<Watched> {
    if process_id.contains(':') {
        return remote_report_state(saved, process_id).await;
    }
    let Some(row) = watched_process(process_id).await? else {
        return Ok(Watched::Missing {
            process_id: process_id.to_owned(),
        });
    };
    let timer = &saved.timer;
    let reported_after = saved
        .report_since
        .as_ref()
        .and_then(|since| since.get(process_id))
        .copied()
        .unwrap_or(timer.created_at_unix_ms);
    #[derive(db::FromRow)]
    struct Event {
        event_type: String,
        metadata: String,
        created_at: String,
    }
    let event = db::connection(APP_READ)?
        .query(
            "select event_type, metadata, created_at from timeline_events
             where process_id = ?
               and ((event_type = 'agent.reported' and created_at >= ?)
                    or (event_type = 'message.sent' and created_at >= ?
                        and json_extract(metadata, '$.to_process_id') = ?
                        and json_extract(metadata, '$.delivery') is null))
             order by created_at asc limit 1",
        )
        .bind(&row.id)
        .bind(iso_ms(reported_after))
        .bind(iso_ms(timer.created_at_unix_ms))
        .bind(timer.owner_process_id.as_deref().unwrap_or(""))
        .select_one_as::<Event>()
        .await?;
    if let Some(event) = event {
        let metadata: Value = serde_json::from_str(&event.metadata).unwrap_or(Value::Null);
        let excerpt = excerpt(
            &[&metadata["title"], &metadata["body"]]
                .into_iter()
                .filter_map(|part| part.as_str().filter(|part| !part.trim().is_empty()))
                .collect::<Vec<_>>()
                .join(": "),
        );
        return Ok(if event.event_type == "agent.reported" {
            Watched::Reported {
                process_id: row.id,
                name: row.name,
                status: metadata["status"]
                    .as_str()
                    .unwrap_or("completed")
                    .to_owned(),
                excerpt,
                at: event.created_at,
            }
        } else {
            Watched::Messaged {
                process_id: row.id,
                name: row.name,
                excerpt,
                at: event.created_at,
            }
        });
    }
    if let Some(message) = message
        && message.from_process_id == row.id
    {
        return Ok(Watched::Messaged {
            process_id: row.id,
            name: row.name,
            excerpt: excerpt(message.body),
            at: crate::time::now_iso(),
        });
    }
    if row.status != "running" {
        return Ok(Watched::Exited {
            process_id: row.id,
            name: row.name,
            status: row.status,
            exit_code: None,
        });
    }
    Ok(Watched::Waiting {
        process_id: row.id,
        name: row.name,
        activity: row.activity,
    })
}

/// A matched line, or the process's end without one; `None` while it runs
/// without printing the text.
async fn output_watched(row: WatchedRow, pattern: &str) -> laravel::Result<Option<Watched>> {
    if let Some(line) = find_output_line(&row.id, pattern).await? {
        return Ok(Some(Watched::Matched {
            process_id: row.id,
            name: row.name,
            line,
        }));
    }
    if row.status != "running" {
        return Ok(Some(Watched::Exited {
            process_id: row.id,
            name: row.name,
            status: row.status,
            exit_code: row.exit_code,
        }));
    }
    Ok(None)
}

/// The last line holding `pattern` that the process's terminal keeps, or
/// that an Integrated agent's conversation text holds.
async fn find_output_line(process_id: &str, pattern: &str) -> laravel::Result<Option<String>> {
    if crate::processes::is_integrated(process_id).await? {
        // A conversation its host no longer serves has nothing left to match.
        let Ok(text) = crate::conversations::conversation_text(process_id).await else {
            return Ok(None);
        };
        return Ok(text
            .split('\n')
            .rev()
            .find(|line| line.contains(pattern))
            .map(str::to_owned));
    }
    let pty = crate::processes::pty_for(process_id).await?;
    let terminals = laravel::resolve::<Terminals>().await?;
    let Ok(result) = terminals
        .request(
            "terminal.process.search",
            &pty,
            json!({ "query": pattern, "case_sensitive": true, "scope": "all", "limit": 1 }),
        )
        .await
    else {
        // A closed terminal has no output left to match.
        return Ok(None);
    };
    let Some(last) = result["matches"]
        .as_array()
        .and_then(|matches| matches.last())
    else {
        return Ok(None);
    };
    Ok(Some(last["text"].as_str().unwrap_or(pattern).to_owned()))
}

async fn watched_process(process_id: &str) -> laravel::Result<Option<WatchedRow>> {
    db::connection(APP_READ)?
        .query(
            "select processes.id, processes.status, processes.activity, processes.created_at,
                    processes.updated_at, processes.exit_code,
                    coalesce((select sessions.title from sessions
                              where sessions.process_id = processes.id
                              order by sessions.started_at desc limit 1), processes.name) as name
             from processes
             where processes.id = ? or processes.pty_process_id = ?
             order by processes.status = 'running' desc
             limit 1",
        )
        .bind(process_id)
        .bind(process_id)
        .select_one_as::<WatchedRow>()
        .await
}

/// What the owner reads: why the timer fired and what each watched process
/// did, so it need not read output to find out. A delay timer's body comes
/// under the same header, so it is never mistaken for the user's message.
async fn callback_text(
    saved: &Saved,
    trigger: Trigger,
    states: &[Watched],
) -> laravel::Result<String> {
    let timer = &saved.timer;
    let name = match &timer.label {
        Some(label) => format!("{} ({label})", timer.id),
        None => timer.id.clone(),
    };
    let body = timer.body.trim();
    match timer.kind {
        TimerKind::Delay => Ok(if body.is_empty() {
            format!("[Patterm timer {name}: time elapsed]")
        } else {
            format!("[Patterm timer {name}: time elapsed]\n{body}")
        }),
        TimerKind::Output => output_callback_text(saved, &name, trigger, states.first()).await,
        kind => {
            let report = matches!(kind, TimerKind::ReportAny | TimerKind::ReportAll);
            let mut lines = vec![format!(
                "[Patterm timer {name}: {}]",
                if trigger == Trigger::Timeout {
                    "max_wait elapsed"
                } else {
                    "condition met"
                }
            )];
            lines.extend(states.iter().map(|state| describe(state, report)));
            if states
                .iter()
                .any(|state| matches!(state, Watched::Reported { .. }))
            {
                lines.push("Read full results with get_conversation_output.".to_owned());
            }
            if !body.is_empty() {
                lines.push(body.to_owned());
            }
            Ok(lines.join("\n"))
        }
    }
}

async fn output_callback_text(
    saved: &Saved,
    name: &str,
    trigger: Trigger,
    state: Option<&Watched>,
) -> laravel::Result<String> {
    let pattern = serde_json::to_string(saved.timer.pattern.as_deref().unwrap_or(""))?;
    let process_id = saved.timer.watched.first().map_or("", String::as_str);
    let row = watched_process(process_id).await?;
    let label = row.as_ref().map_or_else(
        || process_id.to_owned(),
        |row| format!("{} \"{}\"", row.id, row.name),
    );
    let (heading, line) = match (trigger, state) {
        (Trigger::Timeout, _) => (
            "timed out",
            format!(
                "- {label}: {} without printing {pattern}",
                row.as_ref()
                    .filter(|row| row.status != "running")
                    .map_or("still running", |row| row.status.as_str())
            ),
        ),
        (_, Some(Watched::Matched { line, .. })) => (
            "matched",
            format!("- {label}: printed {pattern}: {}", excerpt(line)),
        ),
        (
            _,
            Some(Watched::Exited {
                status, exit_code, ..
            }),
        ) => (
            "ended without a match",
            format!(
                "- {label}: {status}{} without printing {pattern}",
                exit_code
                    .map(|code| format!(" with code {code}"))
                    .unwrap_or_default()
            ),
        ),
        _ => (
            "ended without a match",
            format!("- {process_id}: no longer exists"),
        ),
    };
    let mut lines = vec![
        format!("[Patterm wait_for_pattern {name}: {heading}]"),
        line,
        "Read output with get_process_output or search_output.".to_owned(),
    ];
    let body = saved.timer.body.trim();
    if !body.is_empty() {
        lines.push(body.to_owned());
    }
    Ok(lines.join("\n"))
}

fn describe(state: &Watched, report: bool) -> String {
    match state {
        Watched::Missing { process_id } => format!("- {process_id}: no longer exists"),
        Watched::Exited {
            process_id,
            name,
            status,
            ..
        } => format!(
            "- {process_id} \"{name}\": {status}{}",
            if report { " without reporting" } else { "" }
        ),
        Watched::Reported {
            process_id,
            name,
            status,
            excerpt,
            at,
        } => format!(
            "- {process_id} \"{name}\": reported {status} at {at}{}",
            suffix(excerpt)
        ),
        Watched::Matched {
            process_id,
            name,
            line,
        } => {
            format!("- {process_id} \"{name}\": printed {}", excerpt(line))
        }
        Watched::Messaged {
            process_id,
            name,
            excerpt,
            at,
        } => format!(
            "- {process_id} \"{name}\": sent you a message at {at}{}",
            suffix(excerpt)
        ),
        Watched::Activity {
            process_id,
            name,
            reason,
            activity,
            ..
        } => match *reason {
            "idle" => format!("- {process_id} \"{name}\": idle (its turn ended)"),
            "failed" => format!("- {process_id} \"{name}\": its turn ended with an error"),
            "not_started" => format!("- {process_id} \"{name}\": idle and has not started working"),
            _ => still(process_id, name, activity),
        },
        Watched::Waiting {
            process_id,
            name,
            activity,
        } => still(process_id, name, activity),
    }
}

fn still(process_id: &str, name: &str, activity: &str) -> String {
    let doing = if activity == "idle" {
        "running without a report"
    } else {
        activity
    };
    format!("- {process_id} \"{name}\": still {doing}")
}

fn suffix(excerpt: &str) -> String {
    if excerpt.is_empty() {
        String::new()
    } else {
        format!(": {excerpt}")
    }
}

/// Whitespace runs as one space, cut to 300 characters.
fn excerpt(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Counted in UTF-16 units, as the TS server cuts it.
    if flat.encode_utf16().count() <= EXCERPT_CHARS {
        return flat;
    }
    let mut cut = String::new();
    let mut units = 0;
    for character in flat.chars() {
        units += character.len_utf16();
        if units > EXCERPT_CHARS - 1 {
            break;
        }
        cut.push(character);
    }
    cut.push('…');
    cut
}

fn owner_gone() -> laravel::Error {
    laravel::Error::msg("The timer's owner process no longer exists")
}

/// Inserts or updates a timer only while its owner still exists. A null
/// owner, a paused timer and a stopped process are all valid; only a missing
/// process rejects the write.
async fn persist_guarded(saved: &Saved) -> laravel::Result<bool> {
    let owner = saved.timer.owner_process_id.as_deref();
    let written = db::connection(APP)?
        .query(
            "insert into runtime_timers (id, record)
             select ?, ? where ? is null or exists (
                 select 1 from processes where id = ? or pty_process_id = ?
             )
             on conflict (id) do update set record = excluded.record",
        )
        .bind(&saved.timer.id)
        .bind(serde_json::to_string(saved)?)
        .bind(owner)
        .bind(owner)
        .bind(owner)
        .statement()
        .await?
        .rows_affected();
    Ok(written > 0)
}

/// Updates an existing timer only while its owner still exists, so an edit
/// can never recreate a deleted owner's row.
async fn update_guarded(saved: &Saved) -> laravel::Result<bool> {
    let owner = saved.timer.owner_process_id.as_deref();
    let written = db::connection(APP)?
        .query(
            "update runtime_timers set record = ?
             where id = ? and (? is null or exists (
                 select 1 from processes where id = ? or pty_process_id = ?
             ))",
        )
        .bind(serde_json::to_string(saved)?)
        .bind(&saved.timer.id)
        .bind(owner)
        .bind(owner)
        .bind(owner)
        .statement()
        .await?
        .rows_affected();
    Ok(written > 0)
}

async fn forget(timer_id: &str) -> laravel::Result<()> {
    db::connection(APP)?
        .query("delete from runtime_timers where id = ?")
        .bind(timer_id)
        .statement()
        .await?;
    Ok(())
}

async fn changed() -> laravel::Result<()> {
    DataChanged {
        topics: vec![ChangeTopic::Workbench],
    }
    .dispatch()
    .await
}

fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

fn unix_ms(iso: &str) -> Option<i64> {
    iso.parse::<Timestamp>().ok().map(|at| at.as_millisecond())
}

fn iso_ms(ms: i64) -> String {
    Timestamp::from_millisecond(ms).map_or_else(|_| crate::time::now_iso(), crate::time::iso)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
