//! The history job queue: one job at a time against history.db's single
//! writer, run by a task of its own, so a request or a browser leaving never
//! stops an import.
//!
//! Watcher imports of the same provider and path coalesce: one already
//! queued absorbs the next, and one that is running gets one follow-up.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use patterm_history::{History, ImportRequest, Progress, Provider, SessionTitle, Trigger};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::history::{
    HistoryImportEnqueued, HistoryImportProgress, HistoryImportQueueCounts, HistoryImportQueueJob,
    HistoryImportQueueJobStatus, HistoryImportQueueSnapshot, HistoryProvider,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

use crate::app::App;
use crate::events::{self, DataChanged};

const RECENT_JOBS: usize = 20;
/// Follow-ups a watcher import may queue for changes made while it ran.
const FOLLOW_UPS: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Import(ImportRequest),
    /// Forgets imported history, then imports it again when `reimport`.
    ResetImports {
        reimport: bool,
    },
    DeleteConversation(String),
    DeleteProjectHistory(String),
    SyncTitle(String),
    /// Purges a project's history and deletes its app records in one job, so
    /// no import can start between them.
    RemoveProject {
        project_id: String,
        project_name: String,
        actor: crate::timeline::Actor,
    },
    /// Internal: confirm an alert's tenant and insert it in order with
    /// history mutations, without exposing a new owner tool.
    AdmitAlert(AlertAdmission),
    /// Internal: admit one prepared auto-summary result after the history
    /// reads and APP writes behind it are revalidated in this job.
    AdmitSummary(crate::auto_summaries::history::SummaryAdmission),
}

/// The alert facts needed for an admission job. Attribution is computed
/// outside the queue; this job only re-reads the project and inserts.
///
/// Debug names only the tenant and conversation: a private job must not put
/// its message text into logs or job diagnostics.
#[derive(Clone, PartialEq, Eq)]
pub struct AlertAdmission {
    pub conversation_id: String,
    /// The project the cached attribution named, including `None`.
    pub project_id: Option<String>,
    pub dedupe_key: String,
    pub harness: String,
    pub body: String,
}

impl std::fmt::Debug for AlertAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlertAdmission")
            .field("conversation_id", &self.conversation_id)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

impl Action {
    fn name(&self) -> &'static str {
        match self {
            Self::Import(_) => "import",
            Self::ResetImports { .. } => "reset_imports",
            Self::DeleteConversation(_) => "delete_conversation",
            Self::DeleteProjectHistory(_) => "delete_project_history",
            Self::SyncTitle(_) => "sync_title",
            Self::RemoveProject { .. } => "remove_project",
            Self::AdmitAlert(_) => "admit_alert",
            Self::AdmitSummary(_) => "admit_summary",
        }
    }

    fn request(&self) -> Option<&ImportRequest> {
        match self {
            Self::Import(request) => Some(request),
            _ => None,
        }
    }

    fn is_private(&self) -> bool {
        matches!(self, Self::AdmitAlert(_) | Self::AdmitSummary(_))
    }

    /// Watcher imports of one provider and path share a key.
    fn coalesce_key(&self) -> Option<(Option<Provider>, Option<String>)> {
        let request = self.request()?;
        (request.trigger == Trigger::Watcher).then(|| (request.provider, request.path.clone()))
    }
}

type Status = HistoryImportQueueJobStatus;

fn history_provider(provider: Provider) -> HistoryProvider {
    match provider {
        Provider::Claude => HistoryProvider::Claude,
        Provider::Codex => HistoryProvider::Codex,
        Provider::Opencode => HistoryProvider::Opencode,
        Provider::Agy => HistoryProvider::Agy,
    }
}

fn progress_dto(progress: &Progress<'_>) -> HistoryImportProgress {
    HistoryImportProgress {
        batch_id: progress.batch_id.to_owned(),
        current_file: progress.current_file.map(str::to_owned),
        files_seen: progress.totals.files_seen,
        files_imported: progress.totals.files_imported,
        conversations_imported: progress.totals.conversations_imported,
        messages_imported: progress.totals.messages_imported,
        skipped_count: progress.totals.skipped_count,
        error_count: progress.totals.error_count,
    }
}

struct Job {
    id: String,
    action: Action,
    status: Status,
    queued_at: String,
    started_at: Option<String>,
    finished_at: Option<String>,
    error: Option<String>,
    progress: Option<HistoryImportProgress>,
    result: Option<Value>,
    follow_ups: u32,
}

impl Job {
    fn new(action: Action, follow_ups: u32) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            action,
            status: Status::Queued,
            queued_at: crate::time::now_iso(),
            started_at: None,
            finished_at: None,
            error: None,
            progress: None,
            result: None,
            follow_ups,
        }
    }

    fn snapshot(&self, position: Option<usize>) -> HistoryImportQueueJob {
        let request = self.action.request();
        HistoryImportQueueJob {
            id: self.id.clone(),
            action: self.action.name().to_owned(),
            status: self.status,
            trigger: Some(
                request
                    .map_or("manual", |request| request.trigger.as_str())
                    .to_owned(),
            ),
            provider: request.and_then(|request| request.provider.map(history_provider)),
            path: request.and_then(|request| request.path.clone()),
            project_id: match &self.action {
                Action::Import(request) => request.project_id.clone(),
                Action::DeleteProjectHistory(project_id) => Some(project_id.clone()),
                Action::RemoveProject { project_id, .. } => Some(project_id.clone()),
                Action::AdmitSummary(admission) => Some(admission.project_id().to_owned()),
                _ => None,
            },
            queued_at: self.queued_at.clone(),
            started_at: self.started_at.clone(),
            finished_at: self.finished_at.clone(),
            elapsed_ms: self.started_at.as_deref().map(|started| {
                let end = self.finished_at.as_deref().map_or_else(now_ms, parse_ms);
                (end - parse_ms(started)).max(0)
            }),
            position,
            error: self.error.clone(),
            progress: self.progress.clone(),
            result: self.result.clone(),
        }
    }
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn parse_ms(iso: &str) -> i64 {
    iso.parse::<jiff::Timestamp>()
        .map_or(0, |timestamp| timestamp.as_millisecond())
}

#[derive(Default)]
struct State {
    queued: VecDeque<Job>,
    active: Option<Job>,
    recent: VecDeque<Job>,
    /// A watcher change seen while the matching import ran.
    dirty: HashMap<(Option<Provider>, Option<String>), Action>,
    /// Everyone waiting on a job. A coalesced watcher job can have several.
    waiters: HashMap<String, Vec<oneshot::Sender<Result<Value, String>>>>,
}

impl State {
    fn depth(&self) -> usize {
        self.queued.len() + usize::from(self.active.is_some())
    }
}

/// Runs after each job with its outcome, such as waking automatic summaries.
pub type OnFinished = Arc<dyn Fn(&Action, &Value) + Send + Sync>;

#[derive(Clone)]
pub struct ImportQueue {
    state: Arc<Mutex<State>>,
    work: Arc<Notify>,
    stopped: Arc<AtomicBool>,
    /// Cuts the running job short when the queue stops.
    halt: Arc<Notify>,
}

impl ImportQueue {
    /// Starts the worker task, which runs until [`ImportQueue::stop`].
    pub fn start(app: &App, history: Arc<History>, finished: OnFinished) -> (Self, JoinHandle<()>) {
        let queue = Self {
            state: Arc::default(),
            work: Arc::default(),
            stopped: Arc::default(),
            halt: Arc::default(),
        };
        let worker = tokio::spawn(queue.clone().run(app.clone(), history, finished));
        (queue, worker)
    }

    /// Takes no more jobs and stops the worker, cutting short the job it
    /// runs. Its writes roll back; an import cut short is marked
    /// interrupted when history next opens.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.halt.notify_one();
        self.work.notify_one();
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        crate::util::lock(&self.state)
    }

    pub fn enqueue(&self, action: Action) -> HistoryImportEnqueued {
        self.submit(action, None)
    }

    /// Queues `action` and waits for its result.
    pub async fn run_now(&self, action: Action) -> Result<Value, String> {
        let (sender, receiver) = oneshot::channel();
        let enqueued = self.submit(action, Some(sender));
        if enqueued.status == "stopped" {
            return Err("the history queue stopped".to_owned());
        }
        receiver
            .await
            .unwrap_or_else(|_| Err("the history queue stopped".to_owned()))
    }

    /// Enqueues and registers a waiter in one critical section, so the worker
    /// cannot finish a fast job before its reply channel exists. Every
    /// waiter on a coalesced job is kept; they all receive its outcome.
    fn submit(
        &self,
        action: Action,
        waiter: Option<oneshot::Sender<Result<Value, String>>>,
    ) -> HistoryImportEnqueued {
        let mut state = self.state();
        if self.is_stopped() {
            return HistoryImportEnqueued {
                job_id: String::new(),
                status: "stopped".to_owned(),
                position: None,
                queue_depth: state.depth(),
            };
        }
        let (job_id, status, position) = if let Some(key) = action.coalesce_key() {
            if let Some(index) = state
                .queued
                .iter()
                .position(|job| job.action.coalesce_key().as_ref() == Some(&key))
            {
                (state.queued[index].id.clone(), "queued", Some(index + 1))
            } else if let Some(active) = &state.active
                && active.action.coalesce_key().as_ref() == Some(&key)
            {
                let job_id = active.id.clone();
                state.dirty.insert(key, action);
                (job_id, "queued", None)
            } else {
                let job = Job::new(action, 0);
                let job_id = job.id.clone();
                state.queued.push_back(job);
                (job_id, "queued", Some(state.queued.len()))
            }
        } else {
            let job = Job::new(action, 0);
            let job_id = job.id.clone();
            state.queued.push_back(job);
            (job_id, "queued", Some(state.queued.len()))
        };
        if let Some(waiter) = waiter {
            state
                .waiters
                .entry(job_id.clone())
                .or_default()
                .push(waiter);
        }
        let queue_depth = state.depth();
        drop(state);
        self.work.notify_one();
        HistoryImportEnqueued {
            job_id,
            status: status.to_owned(),
            position,
            queue_depth,
        }
    }

    pub fn snapshot(&self) -> HistoryImportQueueSnapshot {
        self.snapshot_filtered(true)
    }

    pub fn public_snapshot(&self) -> HistoryImportQueueSnapshot {
        self.snapshot_filtered(false)
    }

    fn snapshot_filtered(&self, include_private: bool) -> HistoryImportQueueSnapshot {
        let state = self.state();
        let visible = |job: &&Job| include_private || !job.action.is_private();
        let running = state
            .active
            .as_ref()
            .filter(|job| visible(job))
            .map(|job| job.snapshot(None));
        let queued: Vec<HistoryImportQueueJob> = state
            .queued
            .iter()
            .filter(visible)
            .enumerate()
            .map(|(index, job)| job.snapshot(Some(index + 1)))
            .collect();
        let recent: Vec<HistoryImportQueueJob> = state
            .recent
            .iter()
            .filter(visible)
            .map(|job| job.snapshot(None))
            .collect();
        HistoryImportQueueSnapshot {
            counts: HistoryImportQueueCounts {
                queued: queued.len(),
                running: usize::from(running.is_some()),
                recent_failures: recent
                    .iter()
                    .filter(|job| job.status == Status::Failed)
                    .count(),
            },
            running,
            queued,
            recent,
        }
    }

    /// The batch the running import writes, if any.
    pub fn active_batch(&self) -> Option<String> {
        let state = self.state();
        let progress = state.active.as_ref()?.progress.as_ref()?;
        Some(progress.batch_id.clone())
    }

    async fn run(self, app: App, history: Arc<History>, finished: OnFinished) {
        while !self.is_stopped() {
            let action = {
                let mut state = self.state();
                match state.queued.pop_front() {
                    Some(mut job) => {
                        job.status = Status::Running;
                        job.started_at = Some(crate::time::now_iso());
                        let action = job.action.clone();
                        state.active = Some(job);
                        Some(action)
                    }
                    None => None,
                }
            };
            let Some(action) = action else {
                self.work.notified().await;
                continue;
            };
            let outcome = tokio::select! {
                outcome = self.perform(&app, &history, &action) => outcome,
                () = self.halt.notified() => break,
            };
            if let Ok(result) = &outcome {
                finished(&action, result);
                if changed(result) {
                    events::dispatch(
                        &app,
                        DataChanged {
                            topics: vec![ChangeTopic::History],
                        },
                    )
                    .await;
                }
            }
            self.finish(outcome);
        }
        // Waiters hear that the queue stopped.
        let mut state = self.state();
        state.queued.clear();
        state.active = None;
        state.waiters.clear();
    }

    async fn perform(
        &self,
        app: &App,
        history: &History,
        action: &Action,
    ) -> Result<Value, String> {
        let message = |error: &dyn std::fmt::Display| error.to_string();
        match action {
            Action::Import(request) => self.import(app, history, request).await,
            Action::ResetImports { reimport } => {
                let deleted = history
                    .writer()
                    .reset_imports()
                    .await
                    .map_err(|e| message(&e))?;
                app.usage.invalidate_history();
                if !reimport {
                    return Ok(json!({ "deletedConversations": deleted }));
                }
                let import = self
                    .import(
                        app,
                        history,
                        &ImportRequest {
                            trigger: Trigger::Manual,
                            ..ImportRequest::default()
                        },
                    )
                    .await?;
                Ok(json!({ "deletedConversations": deleted, "import": import }))
            }
            Action::DeleteConversation(id) => {
                let deleted = history
                    .writer()
                    .delete_conversation(id)
                    .await
                    .map_err(|e| message(&e))?;
                app.usage.invalidate_history();
                Ok(json!({ "deleted": deleted }))
            }
            Action::DeleteProjectHistory(project_id) => {
                let deleted = history
                    .writer()
                    .delete_project_history(project_id)
                    .await
                    .map_err(|e| message(&e))?;
                app.usage.invalidate_history();
                Ok(json!({ "deletedConversations": deleted }))
            }
            Action::SyncTitle(session_id) => sync_title(app, history, session_id)
                .await
                .map(|retitled| json!({ "retitled": retitled })),
            Action::RemoveProject {
                project_id,
                project_name,
                actor,
            } => {
                let deleted = history
                    .writer()
                    .delete_project_history(project_id)
                    .await
                    .map_err(|e| message(&e))?;
                app.usage.invalidate_history();
                crate::projects::delete_records(app, project_id, project_name, actor)
                    .await
                    .map_err(|e| message(&e))?;
                Ok(json!({ "deletedConversations": deleted, "removed": true }))
            }
            Action::AdmitAlert(admission) => crate::usage::alerts::admit(app, history, admission)
                .await
                .map(|raised| json!({ "raised": raised }))
                .map_err(|error| error.to_string()),
            Action::AdmitSummary(admission) => {
                crate::auto_summaries::admit(app, history, admission)
                    .await
                    .map_err(|_| {
                        tracing::debug!("summary admission failed");
                        "Summary admission failed.".to_owned()
                    })
            }
        }
    }

    async fn import(
        &self,
        app: &App,
        history: &History,
        request: &ImportRequest,
    ) -> Result<Value, String> {
        let secrets = app
            .secrets
            .known_values(&app.db)
            .await
            .map_err(|error| error.to_string())?;
        let inputs = super::sources::import_inputs(&app.db, &secrets)
            .await
            .map_err(|error| error.to_string())?;
        let state = self.state.clone();
        let mut report = move |progress: &Progress<'_>| {
            let mut state = crate::util::lock(&state);
            if let Some(active) = state.active.as_mut() {
                active.progress = Some(progress_dto(progress));
            }
        };
        let outcome = history
            .ingest(request, &inputs, &mut report)
            .await
            .map_err(|error| error.to_string())?;
        // A rename can precede its first import. Refresh only new rows so
        // reimporting messages cannot replace an already masked History title.
        for mark in outcome
            .resume_marks
            .iter()
            .filter(|mark| mark.newly_imported)
        {
            let result = async {
                if let Some((project_id, title)) = session_title(app, &mark.session_id).await?
                    && title.resume_id == mark.resume_id
                    && title.harness == mark.provider.as_str()
                {
                    history.sync_session_titles(&project_id, &[title]).await?;
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(error) = result {
                tracing::warn!(session_id = %mark.session_id, %error, "could not set an imported conversation's title");
            }
        }
        serde_json::to_value(&outcome).map_err(|error| error.to_string())
    }

    fn finish(&self, outcome: Result<Value, String>) {
        let waiters = {
            let mut state = self.state();
            let Some(mut job) = state.active.take() else {
                return;
            };
            let job_id = job.id.clone();
            job.finished_at = Some(crate::time::now_iso());
            match &outcome {
                Ok(result) => {
                    job.status = Status::Succeeded;
                    job.result = Some(result.clone());
                }
                Err(error) => {
                    tracing::warn!(job = %job.id, action = job.action.name(), %error, "history job failed");
                    job.status = Status::Failed;
                    job.error = Some(error.clone());
                }
            }
            self.follow_up(&mut state, &job);
            state.recent.push_front(job);
            state.recent.truncate(RECENT_JOBS);
            state.waiters.remove(&job_id).unwrap_or_default()
        };
        // Publish the finished job before waking anyone, and wake outside the
        // lock so a waiter can take it immediately.
        for waiter in waiters {
            let _ = waiter.send(outcome.clone());
        }
    }

    /// Queues one more watcher import when files changed while this one
    /// ran, or a file changed under it.
    fn follow_up(&self, state: &mut State, job: &Job) {
        let Some(key) = job.action.coalesce_key() else {
            return;
        };
        let dirty = state.dirty.remove(&key);
        let retry = job.result.as_ref().is_some_and(|result| {
            result["retrySuggested"] == json!(true)
                || result["unstableFiles"]
                    .as_u64()
                    .is_some_and(|count| count > 0)
        });
        if (dirty.is_none() && !retry) || job.follow_ups >= FOLLOW_UPS {
            return;
        }
        let action = dirty.unwrap_or_else(|| job.action.clone());
        state.queued.push_back(Job::new(action, job.follow_ups + 1));
        self.work.notify_one();
    }
}

/// Whether a job changed what history shows.
fn changed(result: &Value) -> bool {
    let import = result.get("import").unwrap_or(result);
    let positive = |value: &Value| value.as_u64().is_some_and(|count| count > 0);
    positive(&import["conversationsImported"])
        || positive(&import["conversationsRetired"])
        || positive(&result["deletedConversations"])
        || positive(&result["retitled"])
        || result["deleted"] == json!(true)
}

/// Read committed names in queue order. A resumed conversation follows its
/// newest session, and a working-directory link alone never changes a title.
async fn session_title(
    app: &App,
    session_id: &str,
) -> Result<Option<(String, SessionTitle)>, sqlx::Error> {
    let title: Option<(String, String, String, String)> = sqlx::query_as(
        "select s.project_id, s.harness, s.resume_id, s.display_name from sessions s
         where s.id = ? and s.display_name is not null and s.harness is not null and s.resume_id <> ''
           and not exists (
               select 1 from sessions newer
               where newer.project_id = s.project_id and newer.harness = s.harness
                 and newer.resume_id = s.resume_id
                 and (newer.started_at, newer.id) > (s.started_at, s.id)
           )",
    )
    .bind(session_id)
    .fetch_optional(app.db.read())
    .await?;
    Ok(title.map(|(project_id, harness, resume_id, display_name)| {
        (
            project_id,
            SessionTitle {
                harness,
                resume_id,
                display_name: Some(display_name),
                ..SessionTitle::default()
            },
        )
    }))
}

async fn sync_title(app: &App, history: &History, session_id: &str) -> Result<usize, String> {
    let Some((project_id, title)) = session_title(app, session_id)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(0);
    };
    let known = app
        .secrets
        .known_values(&app.db)
        .await
        .map_err(|error| error.to_string())?;
    let redacted = history
        .redact_titles(&known)
        .await
        .map_err(|error| error.to_string())?;
    let changed = history
        .sync_session_titles(&project_id, &[title])
        .await
        .map_err(|error| error.to_string())?;
    Ok(changed.len() + redacted as usize)
}
