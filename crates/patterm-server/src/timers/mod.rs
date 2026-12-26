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

use patterm_protocol::timers::{Timer, TimerKind, TimerStatus};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::util::lock;

/// How often idle and report watches look again.
pub(super) const WATCH_POLL: Duration = Duration::from_millis(500);
/// How often an output watch searches again.
pub(super) const OUTPUT_POLL: Duration = Duration::from_secs(1);
const MAX_INSTRUCTIONS: usize = 1_024;
pub(super) const EXCERPT_CHARS: usize = 300;

mod format;
mod runner;
mod store;
mod watch;

use format::callback_text;
use runner::{
    MAX_WAIT_SECONDS, Trigger, after, changed, deadline, entry, new_timer, owner_gone, satisfied,
};
use store::{forget, now_ms};
use watch::{output_watched, report_states, watched_process};

/// A timer as saved, in the TypeScript server's shape.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Saved {
    #[serde(flatten)]
    pub(super) timer: Timer,
    #[serde(default)]
    pub(super) seen_non_idle_process_ids: Vec<String>,
    /// Report timers: per watched process, the Unix ms from which its
    /// reports count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) report_since: Option<HashMap<String, i64>>,
}

#[derive(Debug)]
pub(super) struct Entry {
    pub(super) saved: Saved,
    /// Output watches: the last search, so the next waits its turn.
    pub(super) searched_at: Option<Instant>,
    pub(super) searching: bool,
    /// Held while its owner is replaced: it waits, even when due, until
    /// released. Kept in memory only, so a hold that's never released
    /// ends with the server rather than leaving the timer paused.
    pub(super) held: bool,
    /// Invalidates a check that spans a hold, pause or change of owner.
    pub(super) version: u64,
}

impl Entry {
    pub(super) fn is_pending(&self, version: u64) -> bool {
        self.version == version && !self.held && self.saved.timer.status == TimerStatus::Pending
    }
}

#[derive(Debug, Default)]
pub(super) struct State {
    /// In the order they were set.
    pub(super) timers: Vec<Entry>,
    /// When each agent last gave another work, by `from>to`, oldest first.
    pub(super) instructions: Vec<(String, i64)>,
}

#[derive(Debug)]
pub struct Timers {
    pub(super) state: Mutex<State>,
    /// Serialises timer mutations through their durable write and in-memory update.
    pub(super) writes: Arc<tokio::sync::Mutex<()>>,
    pub(super) wake: Notify,
    pub(super) active: AtomicBool,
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
pub(super) enum Watched {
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
    pub(super) fn satisfied(&self) -> bool {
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

#[derive(Clone, Debug, sqlx::FromRow)]
pub(super) struct WatchedRow {
    pub(super) id: String,
    pub(super) status: String,
    pub(super) activity: String,
    pub(super) created_at: String,
    pub(super) updated_at: String,
    pub(super) exit_code: Option<i64>,
    pub(super) name: String,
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

pub struct WaitOptions {
    pub owner_process_id: Option<String>,
    pub body: String,
    pub max_wait_seconds: Option<f64>,
    pub label: Option<String>,
}

pub struct OutputWait {
    pub process_id: String,
    pub pattern: String,
    pub owner_process_id: String,
    pub body: String,
    pub max_wait_seconds: Option<f64>,
    pub label: Option<String>,
}

impl Timers {
    /// Loads saved timers. They start with [`Timers::activate`].
    pub async fn restore(&self, db: &Database) -> AppResult<()> {
        let rows: Vec<(String, String)> = sqlx::query_as("select id, record from runtime_timers")
            .fetch_all(db.read())
            .await?;
        let mut restored = Vec::new();
        for (id, record) in rows {
            let saved = match serde_json::from_str::<Saved>(&record) {
                Ok(saved) => saved,
                Err(error) => {
                    tracing::warn!(timer_id = id, %error, "a saved timer is unreadable; dropping it");
                    forget(db, &id).await?;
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
                forget(db, &id).await?;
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

    /// Runs one due-timer pass, for tests that don't start the loop.
    #[cfg(test)]
    pub(crate) async fn fire_due_now(&self, app: &App) -> AppResult<()> {
        self.tick(app).await
    }

    pub(super) fn active(&self) -> bool {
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
        app: &App,
        seconds: f64,
        owner_process_id: Option<String>,
        body: String,
        label: Option<String>,
    ) -> AppResult<Timer> {
        if seconds > MAX_WAIT_SECONDS {
            return Err(AppError::refused("A timer can wait at most a year"));
        }
        let now = now_ms();
        let saved = new_timer(
            TimerKind::Delay,
            owner_process_id,
            Vec::new(),
            body,
            label,
            Some(after(now, seconds)),
            now,
        );
        self.register(app, saved, None)
            .await?
            .ok_or_else(owner_gone)
    }

    /// `idle_any` or `idle_all`.
    pub async fn set_idle(
        &self,
        app: &App,
        kind: TimerKind,
        watched: Vec<String>,
        options: WaitOptions,
    ) -> AppResult<Timer> {
        let now = now_ms();
        let saved = new_timer(
            kind,
            options.owner_process_id,
            watched,
            options.body,
            options.label,
            deadline(now, options.max_wait_seconds),
            now,
        );
        self.register(app, saved, None)
            .await?
            .ok_or_else(owner_gone)
    }

    /// `report_any` or `report_all`. A timer the watched processes have
    /// already answered, such as by a fast child that reported before its
    /// parent set it, isn't set: its callback text comes back instead, so
    /// the caller reads the result now rather than in a later wake.
    pub async fn set_report(
        &self,
        app: &App,
        kind: TimerKind,
        watch: ReportWatch<'_>,
        options: WaitOptions,
    ) -> AppResult<(Timer, Option<String>)> {
        let ReportWatch {
            project_id,
            processes: watched,
        } = watch;
        let now = now_ms();
        let mut report_since = HashMap::new();
        for process_id in watched.iter().filter(|watched| !watched.contains(':')) {
            let cutoff = self
                .report_cutoff(
                    &app.db,
                    options.owner_process_id.as_deref(),
                    process_id,
                    now,
                )
                .await?;
            report_since.insert(process_id.clone(), cutoff);
        }
        let mut saved = new_timer(
            kind,
            options.owner_process_id,
            watched,
            options.body,
            options.label,
            deadline(now, options.max_wait_seconds),
            now,
        );
        saved.report_since = Some(report_since);
        if self.active() && !saved.timer.watched.is_empty() {
            let states = report_states(&app.db, &saved, None).await?;
            if satisfied(kind, &states) {
                let text = callback_text(app, &saved, Trigger::Condition, &states).await?;
                return Ok((saved.timer, Some(text)));
            }
        }
        let timer = self
            .register(app, saved, Some(project_id))
            .await?
            .ok_or_else(owner_gone)?;
        Ok((timer, None))
    }

    /// Waits for literal text in a process's output, or for it to end
    /// without printing it. The owner gets one callback either way.
    pub async fn set_output(&self, app: &App, wait: OutputWait) -> AppResult<Timer> {
        let now = now_ms();
        let mut saved = new_timer(
            TimerKind::Output,
            Some(wait.owner_process_id),
            vec![wait.process_id],
            wait.body,
            wait.label,
            deadline(now, wait.max_wait_seconds),
            now,
        );
        saved.timer.pattern = Some(wait.pattern);
        self.register(app, saved, None)
            .await?
            .ok_or_else(owner_gone)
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
        app: &App,
        owner_process_id: &str,
        message: Option<Message<'_>>,
    ) -> AppResult<TakenCallbacks> {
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
            let states = report_states(&app.db, &saved, message).await?;
            if !satisfied(saved.timer.kind, &states) {
                continue;
            }
            if let Some(consumed) = self
                .remove_if(app, &saved.timer.id, |entry| entry.is_pending(version))
                .await?
            {
                taken
                    .texts
                    .push(callback_text(app, &saved, Trigger::Condition, &states).await?);
                taken.taken.push(consumed);
            }
        }
        Ok(taken)
    }

    /// Puts back timers taken for a delivery that failed.
    pub async fn restore_taken(&self, app: &App, taken: TakenCallbacks) -> AppResult<()> {
        for saved in taken.taken {
            let _ = self.register(app, saved, None).await?;
        }
        Ok(())
    }

    pub async fn cancel(&self, app: &App, timer_id: &str) -> AppResult<()> {
        self.remove(app, timer_id).await?;
        Ok(())
    }

    /// Holds timer mutations while a project's owner timers are deleted in
    /// the caller's APP transaction and then cleared from memory.
    pub(crate) async fn lock_removal(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.writes).lock_owned().await
    }

    /// Deletes the durable timers those processes own inside the caller's
    /// writer transaction, returning their IDs for the in-memory cleanup after
    /// the transaction commits. The rows must go while the process IDs exist.
    pub(crate) async fn delete_owned_in(
        &self,
        tx: &mut SqliteConnection,
        process_ids: &[String],
    ) -> AppResult<Vec<String>> {
        if process_ids.is_empty() {
            return Ok(Vec::new());
        }
        let owners = serde_json::to_string(process_ids)?;
        let ids: Vec<String> = sqlx::query_scalar(
            "select id from runtime_timers
             where json_extract(record, '$.ownerProcessId') in (select value from json_each(?))",
        )
        .bind(&owners)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query(
            "delete from runtime_timers
             where json_extract(record, '$.ownerProcessId') in (select value from json_each(?))",
        )
        .bind(&owners)
        .execute(tx)
        .await?;
        Ok(ids)
    }

    /// Forgets the timers whose transaction committed, under the same state
    /// lock as every other timer mutation. Unrelated owners stay.
    pub(crate) async fn finish_removal(
        &self,
        timer_ids: &[String],
        process_ids: &[String],
    ) -> AppResult<()> {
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

    /// Quit: every timer goes.
    pub async fn cancel_all(&self, app: &App) -> AppResult<()> {
        let _writing = self.writes.lock().await;
        sqlx::query("delete from runtime_timers")
            .execute(app.db.write())
            .await?;
        let had = {
            let mut state = lock(&self.state);
            state.instructions.clear();
            !std::mem::take(&mut state.timers).is_empty()
        };
        drop(_writing);
        if had {
            changed(app).await;
        }
        Ok(())
    }

    /// Holds a process's timers while it is replaced, so none
    /// fires into the gap. Returns the IDs to release once the replacement
    /// owns them. A hold isn't a pause: it isn't saved, and the user's own
    /// pauses and resumes still apply.
    pub async fn hold_owner(&self, process_id: &str) -> AppResult<Vec<String>> {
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
    pub async fn release(&self, timer_ids: &[String]) -> AppResult<()> {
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
    ) -> AppResult<Vec<String>> {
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
    pub async fn discard_output_owned(
        &self,
        app: &App,
        owners: &[String],
    ) -> AppResult<Vec<String>> {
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
        sqlx::query("delete from runtime_timers where id in (select value from json_each(?))")
            .bind(serde_json::to_string(&ids)?)
            .execute(app.db.write())
            .await?;
        lock(&self.state)
            .timers
            .retain(|entry| !ids.contains(&entry.saved.timer.id));
        drop(writing);
        changed(app).await;
        Ok(ids)
    }

    /// Reassigns existing timers only while the replacement session is live.
    pub async fn transfer_owner(
        &self,
        app: &App,
        from: &[String],
        to: &str,
        session_id: &str,
    ) -> AppResult<()> {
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
        let mut tx = app.db.begin().await?;
        let live: Option<i64> = sqlx::query_scalar(
            "select 1 from sessions join processes on processes.id = sessions.process_id
             where sessions.id = ? and sessions.process_id = ?
               and sessions.exited_at is null and processes.status = 'running'",
        )
        .bind(session_id)
        .bind(to)
        .fetch_optional(&mut *tx)
        .await?;
        let mut moved = Vec::new();
        if live.is_some() {
            for (id, owner) in &candidates {
                let result = sqlx::query(
                    "update runtime_timers set record = json_set(record, '$.ownerProcessId', ?)
                     where id = ? and json_extract(record, '$.ownerProcessId') = ?",
                )
                .bind(to)
                .bind(id)
                .bind(owner)
                .execute(&mut *tx)
                .await?;
                if result.rows_affected() > 0 {
                    moved.push(id);
                }
            }
        }
        tx.commit().await?;
        for entry in &mut lock(&self.state).timers {
            if moved.contains(&&entry.saved.timer.id) {
                entry.saved.timer.owner_process_id = Some(to.to_owned());
                entry.version += 1;
            }
        }
        drop(writing);
        if !moved.is_empty() {
            self.wake.notify_one();
            changed(app).await;
        }
        Ok(())
    }

    pub async fn pause(&self, app: &App, timer_id: &str) -> AppResult<()> {
        let changed_status = self
            .edit(app, timer_id, |saved| {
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
            changed(app).await;
        }
        Ok(())
    }

    pub async fn resume(&self, app: &App, timer_id: &str) -> AppResult<()> {
        let changed_status = self
            .edit(app, timer_id, |saved| {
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
            changed(app).await;
        }
        Ok(())
    }

    /// Searches what the process printed that its terminal keeps,
    /// scrollback included, so text from before a watch began counts.
    pub async fn output_state(
        &self,
        app: &App,
        process_id: &str,
        pattern: &str,
    ) -> AppResult<OutputState> {
        let Some(row) = watched_process(&app.db, process_id).await? else {
            return Ok(OutputState::Missing);
        };
        let (id, name) = (row.id.clone(), row.name.clone());
        Ok(match output_watched(app, row, pattern).await? {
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
}
