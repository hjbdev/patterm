//! The history job queue: one job at a time against history.db's single
//! writer, run by a task of its own, so a request or a browser leaving never
//! stops an import.
//!
//! Watcher imports of the same provider and path coalesce: one already
//! queued absorbs the next, and one that is running gets one follow-up.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use patterm_history::{History, ImportRequest, Progress, Provider, Trigger};
use patterm_protocol::changes::ChangeTopic;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

use crate::events::DataChanged;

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

    /// Watcher imports of one provider and path share a key.
    fn coalesce_key(&self) -> Option<(Option<Provider>, Option<String>)> {
        let request = self.request()?;
        (request.trigger == Trigger::Watcher).then(|| (request.provider, request.path.clone()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportProgress {
    pub batch_id: String,
    pub current_file: Option<String>,
    pub files_seen: u64,
    pub files_imported: u64,
    pub conversations_imported: u64,
    pub messages_imported: u64,
    pub skipped_count: u64,
    pub error_count: u64,
}

impl From<&Progress<'_>> for ImportProgress {
    fn from(progress: &Progress<'_>) -> Self {
        Self {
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
}

struct Job {
    id: String,
    action: Action,
    status: Status,
    queued_at: String,
    started_at: Option<String>,
    finished_at: Option<String>,
    error: Option<String>,
    progress: Option<ImportProgress>,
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

    fn snapshot(&self, position: Option<usize>) -> JobSnapshot {
        let request = self.action.request();
        JobSnapshot {
            id: self.id.clone(),
            action: self.action.name(),
            status: self.status,
            trigger: request.map_or("manual", |request| request.trigger.as_str()),
            provider: request.and_then(|request| request.provider),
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
    laravel::time::Timestamp::now().as_millisecond()
}

/// A deletion changes history rows without moving the usage marker, so the
/// usage and alert attribution caches must not outlive it. The combined
/// history branch's `RemoveProject` job must call this after its purge and
/// before deleting app records.
async fn forget_usage_history() {
    if let Ok(usage) = laravel::resolve::<crate::usage::Usage>().await {
        usage.invalidate_history();
    }
}

fn parse_ms(iso: &str) -> i64 {
    iso.parse::<laravel::time::Timestamp>()
        .map_or(0, |timestamp| timestamp.as_millisecond())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSnapshot {
    pub id: String,
    pub action: &'static str,
    pub status: Status,
    pub trigger: &'static str,
    pub provider: Option<Provider>,
    pub path: Option<String>,
    pub project_id: Option<String>,
    pub queued_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub elapsed_ms: Option<i64>,
    pub position: Option<usize>,
    pub error: Option<String>,
    pub progress: Option<ImportProgress>,
    pub result: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueSnapshot {
    pub running: Option<JobSnapshot>,
    pub queued: Vec<JobSnapshot>,
    pub recent: Vec<JobSnapshot>,
    pub counts: Counts,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub queued: usize,
    pub running: usize,
    pub recent_failures: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Enqueued {
    pub job_id: String,
    pub status: &'static str,
    pub position: Option<usize>,
    pub queue_depth: usize,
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

/// Runs after each job with its outcome, such as waking semantic search.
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
    pub fn start(history: Arc<History>, finished: OnFinished) -> (Self, JoinHandle<()>) {
        let queue = Self {
            state: Arc::default(),
            work: Arc::default(),
            stopped: Arc::default(),
            halt: Arc::default(),
        };
        let worker = laravel::task::spawn(queue.clone().run(history, finished));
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
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn enqueue(&self, action: Action) -> Enqueued {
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
    ) -> Enqueued {
        let mut state = self.state();
        if self.is_stopped() {
            return Enqueued {
                job_id: String::new(),
                status: "stopped",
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
        Enqueued {
            job_id,
            status,
            position,
            queue_depth,
        }
    }

    pub fn snapshot(&self) -> QueueSnapshot {
        let state = self.state();
        let running = state.active.as_ref().map(|job| job.snapshot(None));
        let queued: Vec<JobSnapshot> = state
            .queued
            .iter()
            .enumerate()
            .map(|(index, job)| job.snapshot(Some(index + 1)))
            .collect();
        let recent: Vec<JobSnapshot> = state.recent.iter().map(|job| job.snapshot(None)).collect();
        QueueSnapshot {
            counts: Counts {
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

    async fn run(self, history: Arc<History>, finished: OnFinished) {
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
                outcome = self.perform(&history, &action) => outcome,
                () = self.halt.notified() => break,
            };
            if let Ok(result) = &outcome {
                finished(&action, result);
                if changed(result) {
                    let _ = DataChanged {
                        topics: vec![ChangeTopic::History],
                    }
                    .dispatch()
                    .await
                    .inspect_err(|error| tracing::warn!(%error, "history change event failed"));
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

    async fn perform(&self, history: &History, action: &Action) -> Result<Value, String> {
        let message = |error: &dyn std::fmt::Display| error.to_string();
        match action {
            Action::Import(request) => self.import(history, request).await,
            Action::ResetImports { reimport } => {
                let deleted = history
                    .writer()
                    .reset_imports()
                    .await
                    .map_err(|e| message(&e))?;
                forget_usage_history().await;
                if !reimport {
                    return Ok(json!({ "deletedConversations": deleted }));
                }
                let import = self
                    .import(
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
                forget_usage_history().await;
                Ok(json!({ "deleted": deleted }))
            }
            Action::DeleteProjectHistory(project_id) => {
                let deleted = history
                    .writer()
                    .delete_project_history(project_id)
                    .await
                    .map_err(|e| message(&e))?;
                forget_usage_history().await;
                Ok(json!({ "deletedConversations": deleted }))
            }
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
                forget_usage_history().await;
                crate::projects::delete_records(project_id, project_name, actor)
                    .await
                    .map_err(|e| message(&e))?;
                Ok(json!({ "deletedConversations": deleted, "removed": true }))
            }
            Action::AdmitAlert(admission) => crate::usage::alerts::admit(history, admission)
                .await
                .map(|raised| json!({ "raised": raised }))
                .map_err(|error| error.to_string()),
            Action::AdmitSummary(admission) => crate::auto_summaries::admit(history, admission)
                .await
                .map_err(|error| {
                    tracing::debug!(%error, "summary admission failed");
                    "Summary admission failed.".to_owned()
                }),
        }
    }

    async fn import(&self, history: &History, request: &ImportRequest) -> Result<Value, String> {
        let secrets = laravel::resolve::<crate::secrets::Secrets>()
            .await
            .map_err(|error| error.to_string())?
            .known_values()
            .await
            .map_err(|error| error.to_string())?;
        let inputs = super::sources::import_inputs(&secrets)
            .await
            .map_err(|error| error.to_string())?;
        let state = self.state.clone();
        let mut report = move |progress: &Progress<'_>| {
            let mut state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(active) = state.active.as_mut() {
                active.progress = Some(progress.into());
            }
        };
        let outcome = history
            .ingest(request, &inputs, &mut report)
            .await
            .map_err(|error| error.to_string())?;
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
        || result["deleted"] == json!(true)
}
