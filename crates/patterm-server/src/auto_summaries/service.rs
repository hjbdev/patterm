//! The automatic summary scheduler (TypeScript `AutoSummaryService`).
//!
//! Enrolment comes from the owner writing to an Integrated agent. Each sweep
//! prepares one bounded history slice per enrolled agent, calls the selected
//! harness CLI outside every history snapshot and APP transaction, then hands
//! the parsed result to the history queue for ordered admission. The visible
//! recap, status and generated title are updated by that admission.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use laravel::db;
use patterm_harness::auto_summary::{
    SummaryContext, SummaryMode, SummaryOutput, SummaryRequest, SummaryRunner, SummaryUsage,
};
use patterm_history::{SummaryIdentity, SummaryMask};
use patterm_protocol::auto_summaries::{AutoSummarySettings, SummaryProvider};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::history::{AutoSummaryHistory, Coverage, SummaryAdmission, SummaryBatch, SummaryTarget};
use crate::database::{APP, APP_READ};
use crate::history::{Action, HistoryService};
use crate::time::now_iso;

const TICK: Duration = Duration::from_secs(1);
/// A thread with no due work is rechecked this often, which picks up
/// history imported while a thread was quiet.
const IDLE_RECOVERY: Duration = Duration::from_secs(10);
/// A new history revision waits for a quiet slice before it is summarised.
const BATCH_QUIET: Duration = Duration::from_secs(2);
/// Small changes during an active turn wait for a settled turn or this long.
const TURN_QUIET: Duration = Duration::from_secs(60);
const SMALL_BATCH_BYTES: usize = 2_000;
const JOB_LIMIT: usize = 2;
const FAILURE_MESSAGE: &str = "Auto-summary failed. Test the summariser in Settings.";
const REFUSED_BUSY: &str = "Summarisers are busy. Try again shortly.";

/// Set while the service runs so a history job can wake the next sweep
/// without waiting for the periodic recovery pass.
static HISTORY_CHANGED: Mutex<Option<Arc<Notify>>> = Mutex::new(None);

/// A running scheduler. One per server, from the container.
#[derive(Default)]
pub struct AutoSummaries {
    state: Mutex<State>,
    wake: Arc<Notify>,
    done: Arc<Notify>,
    stop: Cancel,
    stopping: AtomicBool,
    runner: OnceLock<SummaryRunner>,
    opencode: OnceLock<patterm_harness::opencode::OpenCodeDaemon>,
    loop_task: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for AutoSummaries {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AutoSummaries")
            .field(
                "running",
                &self
                    .loop_task
                    .lock()
                    .map(|task| task.is_some())
                    .unwrap_or(false),
            )
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct State {
    pending: HashMap<String, Pending>,
    in_flight: usize,
    last_error: Option<String>,
    last_error_at: Option<String>,
    dirty: bool,
    last_sweep: Option<Instant>,
    next_due: Option<Instant>,
}

#[derive(Debug)]
struct Pending {
    changed: Instant,
    attempted: Option<Instant>,
    retry_at: Instant,
    failures: u32,
    cancel: Option<Cancel>,
    /// The result waiting for or occupying its FIFO admission slot. It
    /// shares its cancellation with the provider call, so an activity
    /// change can still stop it after the provider returned.
    admission: Option<SummaryAdmission>,
    batch_started: Option<Instant>,
    source_revision: Option<i64>,
}

impl Pending {
    fn new(now: Instant) -> Self {
        Self {
            changed: now,
            attempted: None,
            retry_at: now,
            failures: 0,
            cancel: None,
            admission: None,
            batch_started: None,
            source_revision: None,
        }
    }
}

/// Cancellation shared by the scheduler and one provider call, or by the
/// service and every call.
#[derive(Clone, Debug, Default)]
struct Cancel(Arc<CancelState>);

#[derive(Debug, Default)]
struct CancelState {
    cancelled: AtomicBool,
    wake: Notify,
}

impl Cancel {
    fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
        self.0.wake.notify_waiters();
    }

    fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        loop {
            let notified = self.0.wake.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
            if self.is_cancelled() {
                return;
            }
        }
    }
}

/// Stops one thread's provider call and any result already queued for
/// admission.
fn stop_pending(pending: &mut Pending) {
    if let Some(cancel) = pending.cancel.take() {
        cancel.cancel();
    }
    if let Some(admission) = pending.admission.take() {
        admission.cancel();
    }
}

/// An enrolled agent and the session that owns its current history.
#[derive(Debug, db::FromRow)]
struct Thread {
    process_id: String,
    project_id: String,
    name: String,
    activity: String,
    auto_summary: Option<String>,
    session_id: String,
    harness: String,
    resume_id: Option<String>,
    display_name: Option<String>,
    auto_title: Option<String>,
    last_title: Option<String>,
}

impl Thread {
    fn identity(&self) -> SummaryIdentity<'_> {
        SummaryIdentity {
            project_id: &self.project_id,
            provider: &self.harness,
            session_id: &self.session_id,
            resume_id: self.resume_id.as_deref(),
        }
    }
}

/// What the owner asked the Regenerate dialog to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Inspect,
    Rebuild,
    Cancel,
    Resume,
}

impl Operation {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "inspect" => Some(Self::Inspect),
            "rebuild" => Some(Self::Rebuild),
            "cancel" => Some(Self::Cancel),
            "resume" => Some(Self::Resume),
            _ => None,
        }
    }

    fn changes(self) -> bool {
        self != Self::Inspect
    }
}

impl AutoSummaries {
    /// Starts the scheduler and the registered OpenCode daemon client. Safe
    /// to call once, after history and agents are available.
    pub async fn start(self: &Arc<Self>) -> laravel::Result<()> {
        if self
            .loop_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            return Ok(());
        }
        if self.runner.get().is_none() {
            let environment = crate::shell_environment::resolved().await;
            let _ = self.runner.set(SummaryRunner::new(&environment));
        }
        if self.opencode.get().is_none()
            && let Ok(config) = laravel::resolve::<crate::config::ServerConfig>().await
            && let Some(daemon) = registered_opencode(&config)
        {
            let _ = self.opencode.set(daemon);
        }
        *HISTORY_CHANGED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&self.wake));
        let service = Arc::clone(self);
        let handle = laravel::task::spawn(async move { service.run().await });
        *self
            .loop_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
        Ok(())
    }

    /// Stops scheduling, cancels provider calls, and waits for the jobs that
    /// were in flight to release their admission.
    pub async fn stop(&self) {
        if self.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        self.stop.cancel();
        {
            let mut state = self.state();
            for pending in state.pending.values_mut() {
                if let Some(cancel) = pending.cancel.take() {
                    cancel.cancel();
                }
            }
        }
        *HISTORY_CHANGED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.wake.notify_waiters();
        let task = self
            .loop_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(mut task) = task
            && tokio::time::timeout(Duration::from_secs(5), &mut task)
                .await
                .is_err()
        {
            task.abort();
            tracing::warn!("the auto-summary scheduler did not stop in time");
        }
        let settled = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let notified = self.done.notified();
                if self.in_flight() == 0 {
                    break;
                }
                notified.await;
            }
        })
        .await;
        if settled.is_err() {
            tracing::warn!("auto-summary provider calls were still running at shutdown");
        }
    }

    /// The owner wrote to an agent: it belongs to summaries from now on.
    pub fn touch(&self, process_id: &str) {
        let mut state = self.state();
        state
            .pending
            .entry(process_id.to_owned())
            .or_insert_with(|| Pending::new(Instant::now()));
        state.dirty = true;
        drop(state);
        self.wake.notify_one();
    }

    fn mark_dirty(&self) {
        let mut state = self.state();
        state.dirty = true;
        drop(state);
        self.wake.notify_one();
    }

    /// A setting save or cancellation invalidates every prepared result.
    pub fn settings_changed(&self) {
        let mut state = self.state();
        for pending in state.pending.values_mut() {
            stop_pending(pending);
        }
        state.pending.clear();
        state.last_error = None;
        state.last_error_at = None;
        state.dirty = true;
        drop(state);
        self.wake.notify_one();
    }

    pub fn runtime(&self) -> (u32, Option<String>, Option<String>) {
        let state = self.state();
        (
            u32::try_from(state.in_flight).unwrap_or(u32::MAX),
            state.last_error.clone(),
            state.last_error_at.clone(),
        )
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn in_flight(&self) -> usize {
        self.state().in_flight
    }

    async fn run(self: Arc<Self>) {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = self.wake.notified() => {
                    self.state().dirty = true;
                }
            }
            if self.stopping.load(Ordering::SeqCst) {
                break;
            }
            if self.due() {
                self.sweep().await;
            }
        }
    }

    fn due(&self) -> bool {
        let now = Instant::now();
        let mut state = self.state();
        let due = state.dirty
            || state.next_due.is_none_or(|next_due| next_due <= now)
            || state
                .last_sweep
                .is_none_or(|last| now.duration_since(last) >= IDLE_RECOVERY);
        if due {
            state.dirty = false;
            state.last_sweep = Some(now);
            state.next_due = None;
        }
        due
    }

    async fn sweep(self: &Arc<Self>) {
        let Ok((settings, stamp)) = super::settings_with_stamp().await else {
            self.defer(Instant::now() + TICK);
            return;
        };
        if !settings.enabled {
            self.defer(Instant::now() + IDLE_RECOVERY);
            return;
        }
        let threads = match threads().await {
            Ok(threads) => threads,
            Err(error) => {
                tracing::debug!(%error, "auto-summary threads could not be read");
                self.defer(Instant::now() + TICK);
                return;
            }
        };
        self.prune(&threads);
        let now = Instant::now();
        let mut earliest = now + TICK;
        let mut ordered = threads;
        ordered.sort_by_key(|thread| self.attempted(&thread.process_id));
        for thread in ordered {
            if self.job_count() >= JOB_LIMIT {
                earliest = earliest.min(now + TICK);
                break;
            }
            if awaiting_user(&thread.activity) {
                self.cancel_thread(&thread.process_id);
                continue;
            }
            if self.has_job(&thread.process_id) {
                continue;
            }
            if let Some(at) = self.due_at(&thread.process_id, &settings, now) {
                earliest = earliest.min(at);
                continue;
            }
            let Some((batch, coverage)) = self.prepare(&thread).await else {
                continue;
            };
            if let Some(coverage) = coverage {
                self.publish_coverage(&thread.process_id, coverage).await;
            }
            let Some(batch) = batch else {
                continue;
            };
            let now = Instant::now();
            match self.decide(&thread, &batch, now) {
                Decision::Wait(at) => {
                    earliest = earliest.min(at);
                    continue;
                }
                Decision::Run => {}
            }
            self.launch(&thread, batch, settings.clone(), stamp.clone());
        }
        self.defer(earliest);
    }

    fn defer(&self, at: Instant) {
        let mut state = self.state();
        state.next_due = Some(match state.next_due {
            Some(current) => current.min(at),
            None => at,
        });
    }

    fn attempted(&self, process_id: &str) -> Option<Instant> {
        self.state()
            .pending
            .get(process_id)
            .and_then(|pending| pending.attempted)
    }

    fn job_count(&self) -> usize {
        self.state().in_flight
    }

    fn has_job(&self, process_id: &str) -> bool {
        self.state()
            .pending
            .get(process_id)
            .is_some_and(|pending| pending.cancel.is_some())
    }

    fn due_at(
        &self,
        process_id: &str,
        settings: &AutoSummarySettings,
        now: Instant,
    ) -> Option<Instant> {
        let state = self.state();
        let pending = state.pending.get(process_id)?;
        if pending.cancel.is_some() {
            return Some(now + TICK);
        }
        let interval = Duration::from_secs(u64::from(settings.interval_seconds));
        let interval_due = pending
            .attempted
            .map(|attempted| attempted + interval)
            .unwrap_or(now);
        let due = pending.retry_at.max(interval_due);
        (due > now).then_some(due)
    }

    fn prune(&self, threads: &[Thread]) {
        let live: HashMap<&str, ()> = threads
            .iter()
            .map(|thread| (thread.process_id.as_str(), ()))
            .collect();
        let mut state = self.state();
        state.pending.retain(|process_id, pending| {
            if live.contains_key(process_id.as_str()) {
                return true;
            }
            stop_pending(pending);
            false
        });
    }

    async fn prepare(&self, thread: &Thread) -> Option<(Option<SummaryBatch>, Option<Coverage>)> {
        let running = laravel::resolve::<HistoryService>()
            .await
            .ok()?
            .get()
            .ok()?;
        let secrets = laravel::resolve::<crate::secrets::Secrets>().await.ok()?;
        let known = secrets.known_values().await.ok()?;
        let mask = SummaryMask::new(&known);
        let context = context(thread).await.ok()?;
        match AutoSummaryHistory::new(&running.history)
            .prepare_with_coverage(&thread.identity(), context, &mask)
            .await
        {
            Ok(prepared) => Some(prepared),
            Err(error) => {
                tracing::debug!(process = %thread.process_id, %error, "an auto-summary batch could not be prepared");
                None
            }
        }
    }

    /// Publishes a guarded coverage change, such as a rewritten history
    /// marking the cursor stale, without touching the visible recap or
    /// title.
    async fn publish_coverage(&self, process_id: &str, coverage: Coverage) {
        if coverage != Coverage::Stale {
            return;
        }
        let changed = async {
            Ok::<_, laravel::Error>(
                db::connection(APP)?
                    .query(
                        "update processes set auto_summary_coverage = ?
                         where id = ? and auto_summary_coverage is not ?",
                    )
                    .bind(coverage.as_str())
                    .bind(process_id)
                    .bind(coverage.as_str())
                    .statement()
                    .await?
                    .rows_affected(),
            )
        }
        .await;
        match changed {
            Ok(rows) if rows > 0 => {
                if let Err(error) = (crate::events::DataChanged {
                    topics: vec![patterm_protocol::changes::ChangeTopic::Workbench],
                })
                .dispatch()
                .await
                {
                    tracing::warn!(%error, "a stale summary coverage event failed");
                }
            }
            Ok(_) => {}
            Err(error) => tracing::debug!(%error, "summary coverage could not be published"),
        }
    }

    fn decide(&self, thread: &Thread, batch: &SummaryBatch, now: Instant) -> Decision {
        let mut state = self.state();
        let pending = state
            .pending
            .entry(thread.process_id.clone())
            .or_insert_with(|| Pending::new(now));
        if pending.source_revision != Some(batch.source_revision()) {
            pending.source_revision = Some(batch.source_revision());
            pending.changed = now;
        }
        if now.duration_since(pending.changed) < BATCH_QUIET {
            return Decision::Wait(pending.changed + BATCH_QUIET);
        }
        let started = *pending.batch_started.get_or_insert(now);
        if matches!(thread.activity.as_str(), "working" | "thinking")
            && batch.text().len() < SMALL_BATCH_BYTES
            && now.duration_since(started) < TURN_QUIET
        {
            return Decision::Wait(started + TURN_QUIET);
        }
        Decision::Run
    }

    fn launch(
        self: &Arc<Self>,
        thread: &Thread,
        batch: SummaryBatch,
        settings: AutoSummarySettings,
        stamp: Option<String>,
    ) {
        let cancel = Cancel::default();
        {
            let mut state = self.state();
            if state.in_flight >= JOB_LIMIT || self_in_flight_job(&state, &thread.process_id) {
                return;
            }
            let pending = state
                .pending
                .entry(thread.process_id.clone())
                .or_insert_with(|| Pending::new(Instant::now()));
            pending.cancel = Some(cancel.clone());
            pending.attempted = Some(Instant::now());
            pending.batch_started = None;
            state.in_flight += 1;
        }
        let target = Target {
            process_id: thread.process_id.clone(),
            project_id: thread.project_id.clone(),
            session_id: thread.session_id.clone(),
            harness: thread.harness.clone(),
            resume_id: thread.resume_id.clone(),
        };
        let service = Arc::clone(self);
        let process_id = thread.process_id.clone();
        laravel::task::spawn(async move {
            service
                .run_job(process_id, target, batch, settings, stamp, cancel)
                .await;
        });
    }

    async fn run_job(
        self: Arc<Self>,
        process_id: String,
        target: Target,
        batch: SummaryBatch,
        settings: AutoSummarySettings,
        stamp: Option<String>,
        cancel: Cancel,
    ) {
        let interval = settings.interval_seconds;
        let result = self.invoke(&settings, &batch, &cancel).await;
        let output = match result {
            Ok(output) => output,
            Err(patterm_harness::auto_summary::SummaryError::Cancelled) => {
                self.finish(&process_id, &cancel);
                return;
            }
            Err(error) => {
                tracing::debug!(process = %process_id, %error, "an auto-summary call failed");
                self.failed(&process_id, interval);
                self.finish(&process_id, &cancel);
                return;
            }
        };
        if cancel.is_cancelled() {
            self.finish(&process_id, &cancel);
            return;
        }
        record_usage(Some(&target.project_id), settings.provider, &output.usage).await;
        let result = match output.result {
            Ok(result) => result,
            Err(error) => {
                tracing::debug!(process = %process_id, %error, "an auto-summary reply did not validate");
                self.failed(&process_id, interval);
                self.finish(&process_id, &cancel);
                return;
            }
        };
        let Some(admission) = SummaryAdmission::from_batch(
            &batch,
            SummaryTarget {
                process_id: &target.process_id,
                session_id: &target.session_id,
                harness: &target.harness,
                resume_id: target.resume_id.as_deref(),
            },
            settings,
            stamp,
            result,
        ) else {
            self.touch(&process_id);
            self.finish(&process_id, &cancel);
            return;
        };
        // Publish the same cancellation to the queued admission before it
        // enters the FIFO. A permission/question transition can then stop a
        // result that has not reached its commit fence yet.
        let published = {
            let mut state = self.state();
            match state.pending.get_mut(&process_id) {
                Some(pending)
                    if pending
                        .cancel
                        .as_ref()
                        .is_some_and(|current| current.same(&cancel)) =>
                {
                    pending.admission = Some(admission.clone());
                    true
                }
                _ => false,
            }
        };
        if !published || cancel.is_cancelled() {
            admission.cancel();
            self.finish(&process_id, &cancel);
            return;
        }
        let queue = match laravel::resolve::<HistoryService>().await {
            Ok(history) => match history.get() {
                Ok(running) => Some(running.queue.clone()),
                Err(error) => {
                    tracing::debug!(%error, "auto-summary admission has no history queue");
                    None
                }
            },
            Err(error) => {
                tracing::debug!(%error, "auto-summary admission has no history service");
                None
            }
        };
        if let Some(queue) = queue {
            match queue.run_now(Action::AdmitSummary(admission)).await {
                Ok(outcome) if outcome["admitted"] == json!(true) => self.touch(&process_id),
                Ok(_) => {}
                Err(_) => {
                    tracing::debug!(process = %process_id, "auto-summary admission failed");
                    self.failed(&process_id, interval);
                    self.touch(&process_id);
                }
            }
        }
        self.finish(&process_id, &cancel);
    }

    async fn invoke(
        &self,
        settings: &AutoSummarySettings,
        batch: &SummaryBatch,
        cancel: &Cancel,
    ) -> Result<SummaryOutput, patterm_harness::auto_summary::SummaryError> {
        let provider = settings.provider;
        let Some(runner) = self.runner.get() else {
            return Err(patterm_harness::auto_summary::SummaryError::Unavailable(
                provider,
            ));
        };
        let executable = crate::harnesses::executable(super::harness(provider))
            .await
            .ok()
            .flatten();
        let stop = self.stop.clone();
        let stopped = async {
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = stop.cancelled() => {}
            }
        };
        runner
            .run(
                SummaryRequest {
                    executable: executable.as_deref(),
                    settings,
                    text: batch.text(),
                    mode: SummaryMode::Summary,
                    context: batch.context(),
                    opencode: self.opencode.get(),
                },
                stopped,
            )
            .await
    }

    fn finish(&self, process_id: &str, cancel: &Cancel) {
        let mut state = self.state();
        state.in_flight = state.in_flight.saturating_sub(1);
        if let Some(pending) = state.pending.get_mut(process_id)
            && pending
                .cancel
                .as_ref()
                .is_some_and(|current| current.same(cancel))
        {
            pending.cancel = None;
            pending.admission = None;
        }
        state.dirty = true;
        drop(state);
        self.done.notify_waiters();
        self.wake.notify_one();
    }

    fn failed(&self, process_id: &str, interval_seconds: u16) {
        let mut state = self.state();
        let pending = state
            .pending
            .entry(process_id.to_owned())
            .or_insert_with(|| Pending::new(Instant::now()));
        pending.failures = pending.failures.saturating_add(1);
        let backoff = u64::from(interval_seconds)
            .saturating_mul(1 << pending.failures.min(5))
            .min(600);
        pending.retry_at = Instant::now() + Duration::from_secs(backoff);
        state.last_error = Some(FAILURE_MESSAGE.to_owned());
        state.last_error_at = Some(now_iso());
        state.dirty = true;
        drop(state);
        self.wake.notify_one();
    }

    fn cancel_thread(&self, process_id: &str) -> bool {
        let mut state = self.state();
        let stopped = state
            .pending
            .get(process_id)
            .is_some_and(|pending| pending.cancel.is_some() || pending.admission.is_some());
        if !stopped {
            return false;
        }
        if let Some(mut pending) = state.pending.remove(process_id) {
            stop_pending(&mut pending);
        }
        state.dirty = true;
        drop(state);
        self.wake.notify_one();
        true
    }

    /// Runs the Settings test with the setting the panel is about to save.
    pub async fn test(&self, settings: AutoSummarySettings) -> laravel::Result<()> {
        if self.in_flight() >= JOB_LIMIT {
            return Err(refused(REFUSED_BUSY));
        }
        let provider = settings.provider;
        let Some(runner) = self.runner.get() else {
            return Err(refused(provider_reason(provider)));
        };
        let executable = crate::harnesses::executable(super::harness(provider)).await?;
        let context = SummaryContext::default();
        let stop = self.stop.clone();
        self.begin_test();
        let result = runner
            .run(
                SummaryRequest {
                    executable: executable.as_deref(),
                    settings: &settings,
                    text: "patterm okay",
                    mode: SummaryMode::Test,
                    context: &context,
                    opencode: self.opencode.get(),
                },
                stop.cancelled(),
            )
            .await;
        self.end_test();
        let output = result.map_err(|error| {
            laravel::abort_with(
                laravel::http::StatusCode::UNPROCESSABLE_ENTITY,
                error.to_string(),
            )
        })?;
        record_usage(None, provider, &output.usage).await;
        let result = output.result.map_err(|error| {
            laravel::abort_with(
                laravel::http::StatusCode::UNPROCESSABLE_ENTITY,
                error.to_string(),
            )
        })?;
        if result.summary.trim().to_lowercase() != "patterm okay" {
            return Err(refused(
                "Summariser health check did not return the expected phrase.",
            ));
        }
        Ok(())
    }

    fn begin_test(&self) {
        let mut state = self.state();
        state.in_flight = state.in_flight.saturating_add(1);
    }

    fn end_test(&self) {
        let mut state = self.state();
        state.in_flight = state.in_flight.saturating_sub(1);
        drop(state);
        self.done.notify_waiters();
    }

    /// Inspect, rebuild, pause or resume one session's recap.
    pub async fn control(
        &self,
        session_id: &str,
        operation: Operation,
        project_id: &str,
    ) -> laravel::Result<Value> {
        let thread = control_thread(session_id, project_id).await?;
        if operation.changes()
            && let Some(resume_id) = thread.resume_id.as_deref()
        {
            let latest: Option<String> = db::connection(APP_READ)?
                .query(
                    "select id from sessions where project_id = ? and harness = ? and resume_id = ?
                     order by started_at desc, rowid desc limit 1",
                )
                .bind(project_id)
                .bind(&thread.harness)
                .bind(resume_id)
                .scalar()
                .await?;
            if latest.as_deref() != Some(session_id) {
                return Err(refused(
                    "Open the latest resumed session to change its summary.",
                ));
            }
        }
        let running = laravel::resolve::<HistoryService>()
            .await?
            .get()
            .map_err(|_| refused("Imported conversation history is not ready yet."))?;
        let summary = AutoSummaryHistory::new(&running.history);
        let identity = thread.identity();
        let mut snapshot = summary.snapshot().await?;
        let source = snapshot
            .source(&identity)
            .await?
            .ok_or_else(|| refused("Imported conversation history is not ready yet."))?;
        drop(snapshot);

        match operation {
            Operation::Inspect => {}
            Operation::Rebuild => {
                if !super::settings().await?.enabled {
                    return Err(refused("Enable auto-summaries before rebuilding."));
                }
                summary.rebuild(&identity).await?;
                db::connection(APP)?
                    .query("insert or ignore into auto_summary_enrollments values (?)")
                    .bind(&thread.process_id)
                    .statement()
                    .await?;
            }
            Operation::Resume => {
                if !super::settings().await?.enabled {
                    return Err(refused("Enable auto-summaries before resuming."));
                }
                summary.resume(&identity).await?;
            }
            Operation::Cancel => summary.cancel(&identity).await?,
        }
        if operation.changes() && !self.cancel_thread(&thread.process_id) {
            // The control changed what the scheduler should do even when no
            // call was running, such as a pause or a rebuild.
            self.mark_dirty();
        }

        let mut snapshot = summary.snapshot().await?;
        let state = snapshot
            .state(&identity, &source)
            .await?
            .ok_or_else(|| refused("Imported conversation history is not ready yet."))?;
        drop(snapshot);
        let coverage = Coverage::of(&source, &state);
        db::connection(APP)?
            .query(
                "update processes set auto_summary_coverage = ?
                 where id = ? and auto_summary_coverage is not ?",
            )
            .bind(coverage.as_str())
            .bind(&thread.process_id)
            .bind(coverage.as_str())
            .statement()
            .await?;
        Ok(json!({
            "coverage": coverage.as_str(),
            "totalMessages": source.message_count,
            "processedMessages": state.position,
            "estimatedCalls": ((source.total_bytes + 5999) / 6000).max((source.message_count + 63) / 64),
            "rebuilding": state.rebuild_end.is_some(),
            "paused": state.paused,
            "enabled": super::settings().await?.enabled,
        }))
    }
}

enum Decision {
    Wait(Instant),
    Run,
}

struct Target {
    process_id: String,
    project_id: String,
    session_id: String,
    harness: String,
    resume_id: Option<String>,
}

/// The history job queue finished a write. The scheduler re-reads its
/// enrolled threads rather than waiting for the periodic recovery pass.
pub fn history_changed() {
    if let Some(wake) = HISTORY_CHANGED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    {
        wake.notify_one();
    }
}

/// An activity change can end a turn or leave an agent waiting on the owner.
#[laravel::event::listener]
pub async fn activity_changed(event: laravel::event::Event<crate::events::ActivityChanged>) {
    let waiting = matches!(event.activity.as_str(), "permission" | "question");
    if !matches!(
        event.previous.as_str(),
        "permission" | "question" | "working" | "thinking"
    ) && !waiting
    {
        return;
    }
    if let Ok(service) = laravel::resolve::<AutoSummaries>().await {
        if waiting {
            // The owner must answer before this thread can be summarised.
            // Cancel now rather than waiting for the next sweep, which may
            // be at its job limit or not due.
            service.cancel_thread(&event.process_id);
        } else {
            // Moving off a request lets the thread be prepared again.
            service.touch(&event.process_id);
        }
    }
}

fn awaiting_user(activity: &str) -> bool {
    matches!(activity, "permission" | "question")
}

fn self_in_flight_job(state: &State, process_id: &str) -> bool {
    state
        .pending
        .get(process_id)
        .is_some_and(|pending| pending.cancel.is_some())
}

async fn threads() -> laravel::Result<Vec<Thread>> {
    db::connection(APP_READ)?
        .query(
            "select p.id as process_id, p.project_id, p.name, p.activity, p.auto_summary,
               s.id as session_id, s.harness, s.resume_id, s.display_name, s.auto_title, s.last_title
             from auto_summary_enrollments e
             join processes p on p.id = e.process_id
             join sessions s on s.id = (select id from sessions where process_id = p.id
                                         order by started_at desc, rowid desc limit 1)
             where p.parent_process_id is null and p.kind = 'agent' and p.status != 'closed'
               and not exists (select 1 from sessions newer
                 where s.resume_id is not null and newer.resume_id = s.resume_id
                   and newer.project_id = s.project_id and newer.harness = s.harness
                   and (newer.started_at > s.started_at
                     or (newer.started_at = s.started_at and newer.rowid > s.rowid)))",
        )
        .select_as::<Thread>()
        .await
}

async fn context(thread: &Thread) -> laravel::Result<SummaryContext> {
    let references: Vec<(Option<String>, Option<String>)> = db::connection(APP_READ)?
        .query(
            "select r.title, r.identifier from session_references sr
             join external_references r on r.id = sr.reference_id
             where sr.session_id = ? order by r.created_at limit 5",
        )
        .bind(&thread.session_id)
        .select_as::<(Option<String>, Option<String>)>()
        .await?;
    let todos: Vec<(String, String)> = db::connection(APP_READ)?
        .query(
            "select t.title, t.status from todo_assignments a join todos t on t.id = a.todo_id
             where a.session_id = ? order by t.created_at limit 5",
        )
        .bind(&thread.session_id)
        .select_as::<(String, String)>()
        .await?;
    let references = references
        .into_iter()
        .map(|(title, identifier)| {
            [identifier, title]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(": ")
        })
        .collect();
    let todos = todos
        .into_iter()
        .map(|(title, status)| format!("{title} ({status})"))
        .collect();
    let name = thread
        .display_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&thread.name);
    // The history batch masks each field and then caps it. Clipping here
    // first could cut through a known vault value and leave its prefix
    // unmatchable.
    Ok(SummaryContext {
        thread_name: Some(Some(name.to_owned())),
        references: Some(references),
        todos: Some(todos),
        previous_summary: Some(
            thread
                .auto_summary
                .as_deref()
                .filter(|text| !text.is_empty())
                .map(str::to_owned),
        ),
        previous_title: Some(
            thread
                .auto_title
                .as_deref()
                .filter(|text| !text.is_empty())
                .map(str::to_owned),
        ),
        native_title: Some(
            thread
                .last_title
                .as_deref()
                .filter(|text| !text.is_empty())
                .map(str::to_owned),
        ),
        ..SummaryContext::default()
    })
}

async fn control_thread(session_id: &str, project_id: &str) -> laravel::Result<Thread> {
    db::connection(APP_READ)?
        .query(
            "select p.id as process_id, p.project_id, p.name, p.activity, p.auto_summary,
               s.id as session_id, s.harness, s.resume_id, s.display_name, s.auto_title, s.last_title
             from sessions s join processes p on p.id = s.process_id
             where s.id = ? and s.project_id = ? and p.project_id = ?
               and p.kind = 'agent' and p.parent_process_id is null and p.status != 'closed'",
        )
        .bind(session_id)
        .bind(project_id)
        .bind(project_id)
        .select_one_as::<Thread>()
        .await?
        .ok_or_else(|| refused("Summary session not found."))
}

async fn record_usage(project_id: Option<&str>, provider: SummaryProvider, usage: &[SummaryUsage]) {
    if usage.is_empty() {
        return;
    }
    let provider = provider.as_str();
    let occurred_at = now_iso();
    let recorded = db::transaction(async |tx| {
        for entry in usage {
            tx.query(
                "insert into auto_summary_usage
                   (project_id, provider, model, occurred_at, input_tokens, cache_read_tokens,
                    cache_write_tokens, cache_write_1h_tokens, output_tokens, reasoning_tokens,
                    cost_usd)
                 values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(project_id)
            .bind(provider)
            .bind(&entry.model)
            .bind(&occurred_at)
            .bind(entry.input_tokens)
            .bind(entry.cache_read_tokens)
            .bind(entry.cache_write_tokens)
            .bind(entry.cache_write_1h_tokens)
            .bind(entry.output_tokens)
            .bind(entry.reasoning_tokens)
            .bind(entry.reported_cost)
            .statement()
            .await?;
        }
        Ok(())
    })
    .await;
    if let Err(error) = recorded {
        tracing::warn!(%error, "auto-summary token usage could not be recorded");
    }
}

fn registered_opencode(
    config: &crate::config::ServerConfig,
) -> Option<patterm_harness::opencode::OpenCodeDaemon> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let state_home = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"));
    let token = patterm_harness::opencode::BridgeToken::persistent(&config.data_dir).ok()?;
    let mut env: Vec<(String, String)> = crate::hosts::child_environment().into_iter().collect();
    env.sort();
    let mcp = Box::new(|| patterm_harness::opencode::McpInstall {
        shim: Vec::new(),
        socket: String::new(),
        servers: Vec::new(),
    });
    Some(patterm_harness::opencode::OpenCodeDaemon::new(
        patterm_harness::opencode::DaemonConfig::new(state_home, home, env, token, mcp),
    ))
}

fn provider_reason(provider: SummaryProvider) -> String {
    format!(
        "{} was not discovered. Install it and sign in with its native CLI.",
        provider.label()
    )
}

fn refused(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(
        laravel::http::StatusCode::UNPROCESSABLE_ENTITY,
        message.into(),
    )
}
