use std::time::Duration;

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::timers::{Timer, TimerKind, TimerStatus};
use tokio::time::Instant;

use super::format::callback_text;
use super::store::{forget, now_ms, persist_guarded_on, unix_ms, update_guarded};
use super::watch::{current_states, idle_states, output_watched, report_states, watched_process};
use super::{Entry, OUTPUT_POLL, Saved, Timers, WATCH_POLL, Watched, lock};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events;

impl Timers {
    /// Fires timers as they come due or their conditions hold. Runs for the
    /// server's life; nothing fires until [`Timers::activate`].
    pub async fn run(app: App) {
        loop {
            let next = if app.timers.active() {
                if let Err(error) = app.timers.tick(&app).await {
                    tracing::warn!(%error, "checking timers failed");
                }
                app.timers.next_wake()
            } else {
                None
            };
            match next {
                Some(at) => {
                    tokio::select! {
                        () = app.timers.wake.notified() => {}
                        () = tokio::time::sleep_until(at) => {}
                    }
                }
                None => app.timers.wake.notified().await,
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
                    // The search wakes the loop when it ends.
                    TimerKind::Output if entry.searching => None,
                    TimerKind::Output => Some(entry.searched_at.map_or(now, |at| at + OUTPUT_POLL)),
                    _ => Some(now + WATCH_POLL),
                };
                due.into_iter().chain(poll).min()
            })
            .min()
    }

    pub(super) async fn tick(&self, app: &App) -> AppResult<()> {
        let now = now_ms();
        let pending: Vec<(Saved, u64, bool)> = {
            let mut state = lock(&self.state);
            let instant = Instant::now();
            state
                .timers
                .iter_mut()
                .filter(|entry| entry.saved.timer.status == TimerStatus::Pending && !entry.held)
                .map(|entry| {
                    // Output watches search each second, never overlapping,
                    // until their deadline fires them instead.
                    let search = entry.saved.timer.kind == TimerKind::Output
                        && !entry.searching
                        && entry.saved.timer.fires_at_unix_ms.is_none_or(|at| at > now)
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
            if search {
                // A busy host can take seconds to answer, so searches run
                // beside the loop rather than holding up every other timer.
                let app = app.clone();
                tokio::spawn(async move { app.timers.search(&app, saved, version).await });
                continue;
            }
            let id = saved.timer.id.clone();
            if let Err(error) = self.check(app, saved, version, now).await {
                tracing::warn!(timer_id = id, %error, "checking a timer failed");
            }
        }
        Ok(())
    }

    async fn search(&self, app: &App, saved: Saved, version: u64) {
        let id = saved.timer.id.clone();
        if let Err(error) = self.check_output(app, saved, version).await {
            tracing::warn!(timer_id = id, %error, "checking a timer failed");
        }
        if let Some(entry) = lock(&self.state)
            .timers
            .iter_mut()
            .find(|entry| entry.saved.timer.id == id)
        {
            entry.searching = false;
        }
        self.wake.notify_one();
    }

    async fn check(&self, app: &App, mut saved: Saved, version: u64, now: i64) -> AppResult<()> {
        let kind = saved.timer.kind;
        if saved.timer.fires_at_unix_ms.is_some_and(|at| at <= now) {
            return self.fire(app, saved, version, Trigger::Timeout, None).await;
        }
        match kind {
            TimerKind::Delay | TimerKind::Output => Ok(()),
            TimerKind::IdleAny | TimerKind::IdleAll => {
                if saved.timer.watched.is_empty() {
                    return Ok(());
                }
                let before = saved.seen_non_idle_process_ids.len();
                let states = idle_states(&app.db, &mut saved).await?;
                if saved.seen_non_idle_process_ids.len() != before {
                    self.update_seen(app, &saved).await?;
                }
                if satisfied(kind, &states) {
                    self.fire(app, saved, version, Trigger::Condition, Some(states))
                        .await?;
                }
                Ok(())
            }
            TimerKind::ReportAny | TimerKind::ReportAll => {
                if saved.timer.watched.is_empty() {
                    return Ok(());
                }
                let states = report_states(&app.db, &saved, None).await?;
                if satisfied(kind, &states) {
                    self.fire(app, saved, version, Trigger::Condition, Some(states))
                        .await?;
                }
                Ok(())
            }
        }
    }

    async fn check_output(&self, app: &App, saved: Saved, version: u64) -> AppResult<()> {
        if self.cancel_if_owner_gone(app, &saved, version).await? {
            return Ok(());
        }
        let (Some(target), Some(pattern)) = (saved.timer.watched.first(), &saved.timer.pattern)
        else {
            return Ok(());
        };
        let state = match watched_process(&app.db, target).await? {
            None => Some(Watched::Missing {
                process_id: target.clone(),
            }),
            Some(row) => output_watched(app, row, pattern).await?,
        };
        if let Some(state) = state {
            self.fire(app, saved, version, Trigger::Condition, Some(vec![state]))
                .await?;
        }
        Ok(())
    }

    /// An output watch can wait indefinitely, so it ends with the agent
    /// that set it rather than calling back a closed one.
    async fn cancel_if_owner_gone(
        &self,
        app: &App,
        saved: &Saved,
        version: u64,
    ) -> AppResult<bool> {
        let Some(owner) = saved.timer.owner_process_id.as_deref() else {
            return Ok(false);
        };
        if saved.timer.kind != TimerKind::Output {
            return Ok(false);
        }
        let running = watched_process(&app.db, owner)
            .await?
            .is_some_and(|row| row.status == "running");
        if running {
            return Ok(false);
        }
        // The check took a moment: a timer moved to another owner, held for
        // a replacement or paused meanwhile stays.
        self.remove_if(app, &saved.timer.id, |entry| {
            entry.saved.timer.owner_process_id.as_deref() == Some(owner)
                && entry.is_pending(version)
        })
        .await?;
        Ok(true)
    }

    async fn fire(
        &self,
        app: &App,
        saved: Saved,
        version: u64,
        trigger: Trigger,
        states: Option<Vec<Watched>>,
    ) -> AppResult<()> {
        if !self.active() || self.cancel_if_owner_gone(app, &saved, version).await? {
            return Ok(());
        }
        let states = match states {
            Some(states) => states,
            None => current_states(&app.db, &saved).await?,
        };
        let text = callback_text(app, &saved, trigger, &states).await?;
        let Some(consumed) = self
            .remove_if(app, &saved.timer.id, |entry| entry.is_pending(version))
            .await?
        else {
            return Ok(());
        };
        if let Some(owner) = &consumed.timer.owner_process_id
            && !text.is_empty()
        {
            // A bot in Focus mode holds the callback in its scoped inbox
            // before any native prompt; other owners read it directly.
            match app
                .bots_relay
                .deliver_timer(
                    app,
                    owner,
                    &text,
                    &consumed.timer.id,
                    &consumed.timer.watched,
                )
                .await
            {
                Ok(crate::agent_messages::Typed::Queued(_)) => {
                    tracing::debug!(
                        timer_id = saved.timer.id,
                        process_id = owner,
                        "a timer callback was held for Focus"
                    );
                }
                Ok(crate::agent_messages::Typed::Dropped) => {
                    tracing::debug!(
                        timer_id = saved.timer.id,
                        process_id = owner,
                        "a timer callback was dropped with its purview"
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(timer_id = saved.timer.id, process_id = owner, %error, "a timer callback could not be sent");
                }
            }
        }
        Ok(())
    }

    pub(super) async fn register(
        &self,
        app: &App,
        saved: Saved,
        watch_project: Option<&str>,
    ) -> AppResult<Option<Timer>> {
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
                    let mut tx = app.db.begin().await?;
                    for host_id in remote_hosts {
                        crate::cross_host::remote_project_in(&mut tx, host_id, project_id).await?;
                    }
                    let written = persist_guarded_on(&mut *tx, &saved).await?;
                    if written {
                        tx.commit().await?;
                    }
                    written
                } else {
                    persist_guarded_on(app.db.write(), &saved).await?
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
        changed(app).await;
        Ok(Some(timer))
    }

    pub(super) async fn remove(&self, app: &App, timer_id: &str) -> AppResult<()> {
        self.remove_if(app, timer_id, |_| true).await?;
        Ok(())
    }

    /// Rechecks the timer under the write lock before committing its removal.
    pub(super) async fn remove_if(
        &self,
        app: &App,
        timer_id: &str,
        matches: impl FnOnce(&Entry) -> bool,
    ) -> AppResult<Option<Saved>> {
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
        forget(&app.db, timer_id).await?;
        let removed = lock(&self.state).timers.remove(index).saved;
        drop(writing);
        changed(app).await;
        Ok(Some(removed))
    }

    pub(super) async fn edit(
        &self,
        app: &App,
        timer_id: &str,
        apply: impl FnOnce(&mut Saved) -> bool,
    ) -> AppResult<bool> {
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
        if !update_guarded(&app.db, &saved).await? {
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
                changed(app).await;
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

    async fn update_seen(&self, app: &App, saved: &Saved) -> AppResult<()> {
        self.edit(app, &saved.timer.id, |current| {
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
    pub(super) async fn report_cutoff(
        &self,
        db: &Database,
        owner: Option<&str>,
        process_id: &str,
        created_at: i64,
    ) -> AppResult<i64> {
        let Some(owner) = owner else {
            return Ok(created_at);
        };
        let noted = lock(&self.state)
            .instructions
            .iter()
            .find(|(key, _)| *key == format!("{owner}>{process_id}"))
            .map(|(_, at)| *at);
        let spawned: Option<String> = sqlx::query_scalar(
            "select created_at from processes
             where (id = ? or pty_process_id = ?) and parent_process_id = ?
             order by status = 'running' desc limit 1",
        )
        .bind(process_id)
        .bind(process_id)
        .bind(owner)
        .fetch_optional(db.read())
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
pub(super) enum Trigger {
    Condition,
    Timeout,
}

pub(super) fn entry(saved: Saved) -> Entry {
    Entry {
        saved,
        searched_at: None,
        searching: false,
        held: false,
        version: 0,
    }
}

pub(super) fn new_timer(
    kind: TimerKind,
    owner_process_id: Option<String>,
    watched: Vec<String>,
    body: String,
    label: Option<String>,
    fires_at_unix_ms: Option<i64>,
    now: i64,
) -> Saved {
    let id = uuid::Uuid::new_v4().to_string().replace('-', "");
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

/// The longest a timer waits.
pub(super) const MAX_WAIT_SECONDS: f64 = 365.0 * 24.0 * 60.0 * 60.0;

/// The Unix ms `seconds` from `now`, at most [`MAX_WAIT_SECONDS`] away.
pub(super) fn after(now: i64, seconds: f64) -> i64 {
    now + (seconds.clamp(0.0, MAX_WAIT_SECONDS) * 1000.0) as i64
}

/// A rescue deadline, when one was asked for.
pub(super) fn deadline(now: i64, max_wait_seconds: Option<f64>) -> Option<i64> {
    max_wait_seconds
        .filter(|seconds| *seconds > 0.0)
        .map(|seconds| after(now, seconds))
}

pub(super) fn satisfied(kind: TimerKind, states: &[Watched]) -> bool {
    match kind {
        TimerKind::IdleAny | TimerKind::ReportAny => states.iter().any(Watched::satisfied),
        _ => states.iter().all(Watched::satisfied),
    }
}

pub(super) fn owner_gone() -> AppError {
    AppError::refused("The timer's owner process no longer exists")
}

pub(super) async fn changed(app: &App) {
    events::data_changed(app, &[ChangeTopic::Workbench]).await;
}
