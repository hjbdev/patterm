//! Conversation history: history.db, the sources it imports from, the job
//! queue that writes it, its watcher, and semantic search.
//!
//! The crate owns history.db; this module feeds it what app.db knows and
//! runs its long work on tasks of its own.

pub mod checkpoints;
pub mod model_installer;
pub mod queue;
pub mod semantic;
pub mod sources;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use patterm_history::{History, HistoryWatcher, ImportRequest, Options, Trigger, WatchOptions};
use patterm_protocol::changes::ChangeTopic;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

pub use queue::{Action, AlertAdmission, ImportQueue};
pub use semantic::Semantic;

/// Tells clients that semantic search's model or index state changed. Called
/// from work that has the application context, such as the embedding loop or
/// an install task.
pub(crate) fn announce_semantic_search() {
    if laravel::context::Context::current().is_none() {
        return;
    }
    drop(laravel::task::spawn(async {
        let _ = crate::events::DataChanged {
            topics: vec![ChangeTopic::SemanticSearch],
        }
        .dispatch()
        .await;
    }));
}

/// The first import waits this long, so startup isn't competing with it.
const STARTUP_IMPORT_DELAY: Duration = Duration::from_secs(10);
/// How long stopping waits for history's tasks to end.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// Where agent CLIs keep their history: the owner's home and environment,
/// or, for tests, a home of their own with an empty environment.
#[derive(Debug, Clone)]
pub enum HistoryHome {
    Owner,
    Isolated(PathBuf),
}

pub struct Running {
    pub history: Arc<History>,
    pub queue: ImportQueue,
    pub semantic: Arc<Semantic>,
    watcher: Mutex<Option<HistoryWatcher>>,
    stopping: watch::Sender<bool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

/// Set once history has opened; the tools and pages read it.
#[derive(Default)]
pub struct HistoryService {
    running: OnceLock<Arc<Running>>,
}

impl std::fmt::Debug for HistoryService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HistoryService")
            .field("open", &self.running.get().is_some())
            .finish()
    }
}

impl HistoryService {
    pub fn get(&self) -> laravel::Result<Arc<Running>> {
        self.running
            .get()
            .cloned()
            .ok_or_else(|| laravel::Error::msg("conversation history is not available"))
    }

    /// Opens history.db, saves the CLIs' default sources, and starts the
    /// queue, the watcher and semantic indexing. Imports start after
    /// [`STARTUP_IMPORT_DELAY`] unless `startup_import` is false.
    pub async fn start(
        &self,
        data_dir: &Path,
        home: &HistoryHome,
        startup_import: bool,
    ) -> laravel::Result<Arc<Running>> {
        let history = Arc::new(
            History::open(
                &data_dir.join("history.db"),
                Options {
                    quiet_replies: Some(data_dir.join("harness/claude/quiet-replies")),
                    ..Options::default()
                },
            )
            .await
            .map_err(|error| laravel::Error::msg(error.to_string()))?,
        );
        // A staged history database was copied before this server could read
        // the vault. Mask stored titles before readers see the database.
        let known = laravel::resolve::<crate::secrets::Secrets>()
            .await?
            .known_values()
            .await?;
        let titles = history
            .redact_titles(&known)
            .await
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        if titles > 0 {
            tracing::info!(titles, "redacted stored history titles");
        }
        let defaults = match home {
            HistoryHome::Owner => {
                patterm_history::default_sources(&crate::paths::home()?, &|name| {
                    std::env::var(name).ok()
                })
            }
            HistoryHome::Isolated(home) => patterm_history::default_sources(home, &|_| None),
        };
        sources::enable_defaults(&defaults).await?;

        let semantic = Semantic::new(history.clone(), data_dir);
        let woken = semantic.clone();
        let (queue, worker) = ImportQueue::start(
            history.clone(),
            Arc::new(move |action, _result| {
                if !matches!(action, Action::AdmitAlert(_) | Action::AdmitSummary(_)) {
                    woken.wake();
                    crate::auto_summaries::service::history_changed();
                }
            }),
        );
        let mut tasks = vec![worker, laravel::task::spawn(semantic.clone().run())];
        let (stopping, _) = watch::channel(false);

        let (imports, mut requested) = mpsc::unbounded_channel::<ImportRequest>();
        let watcher =
            HistoryWatcher::start(sources::watched().await?, imports, WatchOptions::default());
        let forwarded = queue.clone();
        let mut stopped = stopping.subscribe();
        tasks.push(laravel::task::spawn(async move {
            loop {
                tokio::select! {
                    request = requested.recv() => match request {
                        Some(request) => {
                            forwarded.enqueue(Action::Import(request));
                        }
                        None => break,
                    },
                    _ = stopped.wait_for(|stop| *stop) => break,
                }
            }
        }));
        if startup_import {
            let startup = queue.clone();
            let mut stopped = stopping.subscribe();
            tasks.push(laravel::task::spawn(async move {
                tokio::select! {
                    () = tokio::time::sleep(STARTUP_IMPORT_DELAY) => {
                        startup.enqueue(Action::Import(ImportRequest {
                            trigger: Trigger::Startup,
                            ..ImportRequest::default()
                        }));
                    }
                    _ = stopped.wait_for(|stop| *stop) => {}
                }
            }));
        }

        let running = Arc::new(Running {
            history,
            queue,
            semantic,
            watcher: Mutex::new(Some(watcher)),
            stopping,
            tasks: Mutex::new(tasks),
        });
        self.running
            .set(running.clone())
            .map_err(|_| laravel::Error::msg("conversation history already started"))?;
        laravel::resolve::<crate::memory::review::MemoryReview>()
            .await?
            .set_history(Some(running.history.clone()));
        Ok(running)
    }
}

impl Running {
    /// Asks the watcher to import a provider's sources now, as an Integrated
    /// turn ends. The watcher coalesces with its own pending import, and the
    /// queue runs it in the background.
    pub fn flush(&self, provider: patterm_history::Provider) {
        let watcher = self
            .watcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(watcher) = watcher.as_ref() {
            watcher.flush(provider);
        }
    }

    /// Closes model-install admission without waiting. The server calls this
    /// at the global shutdown transition, before any drain awaits, so a
    /// request that already resolved this running service cannot start a
    /// worker. [`stop`](Self::stop) still cancels and waits.
    pub fn close_install(&self) {
        self.semantic.installer().close();
    }

    /// Stops watching, takes no more jobs, and waits for the queue, the
    /// embedding loop and the startup import to end, so nothing writes
    /// history.db once the server releases its lock. An import cut short is
    /// marked interrupted when history next opens.
    pub async fn stop(&self) {
        self.watcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.queue.stop();
        self.semantic.stop();
        self.stopping.send_replace(true);
        let tasks = std::mem::take(
            &mut *self
                .tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let joined = tokio::time::timeout(STOP_WAIT, async {
            for task in tasks {
                if let Err(error) = task.await {
                    tracing::warn!(%error, "a history task failed");
                }
            }
        })
        .await;
        if joined.is_err() {
            tracing::warn!("history's tasks were still running after {STOP_WAIT:?}");
        }
        let installer = self.semantic.installer().clone();
        // Idempotent: admission is already closed by the global transition.
        self.close_install();
        if tokio::time::timeout(STOP_WAIT, installer.settled())
            .await
            .is_err()
        {
            tracing::warn!("the model install was still running after {STOP_WAIT:?}");
        }
    }

    /// Closes history.db once requests have drained.
    pub async fn close(&self) {
        self.history.close().await;
    }
}
