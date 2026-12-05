//! Semantic history search on this host: the owner's setting, the model,
//! and the loop that embeds history as imports change it.
//!
//! It is optional throughout. While it is off, the model is missing, or
//! it is loading or failing, searches return keyword results alone, and
//! imports never wait on it. The loop embeds one conversation at a time
//! from history.db's queue, so its work is bounded by that queue, and the
//! model unloads after ten idle minutes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use patterm_history::History;
use patterm_history::semantic::{
    Embedder, EmbeddingCounts, IndexStep, PassageIndex, SEMANTIC_TIMEOUT, SemanticQuery,
};
use patterm_protocol::changes::ChangeTopic;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::app::App;
use crate::database::Database;
use crate::history::model_installer::{Installer, OnChange};
use crate::settings::Setting;

const IDLE_POLL: Duration = Duration::from_secs(15);
const WAITING_POLL: Duration = Duration::from_secs(5);
const BUSY_RETRY: Duration = Duration::from_secs(2);
const UNLOAD_AFTER: Duration = Duration::from_secs(10 * 60);

/// Off until the owner installs the model and turns it on. The setting
/// belongs to this host, like its history.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticSearchSettings {
    #[serde(default)]
    pub enabled: bool,
}

impl Setting for SemanticSearchSettings {
    const KEY: &'static str = "semantic_search.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::SemanticSearch];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexState {
    Off,
    Loading,
    Indexing,
    Waiting,
    Idle,
    Error,
}

struct State {
    index: IndexState,
    error: Option<String>,
    embedder: Option<Arc<Embedder>>,
    last_use: Instant,
}

pub struct Semantic {
    history: Arc<History>,
    model: PathBuf,
    installer: Arc<Installer>,
    threads: u16,
    passages: PassageIndex,
    state: Mutex<State>,
    /// Loads the model once for every caller waiting on it.
    loading: tokio::sync::Mutex<()>,
    /// One rebuild or removal at a time, and never beside an embed step.
    maintenance: tokio::sync::Mutex<()>,
    /// Requests waiting for the maintenance lock. The embed loop stops
    /// between inference batches while one is waiting.
    maintenance_waiters: AtomicUsize,
    wake: Notify,
    stopped: AtomicBool,
    on_change: OnceLock<OnChange>,
}

impl Semantic {
    pub fn new(history: Arc<History>, data_dir: &std::path::Path) -> Arc<Self> {
        let parallelism = std::thread::available_parallelism().map_or(1, usize::from);
        let installer = Arc::new(Installer::new(data_dir));
        Arc::new(Self {
            history,
            model: installer.path().to_path_buf(),
            installer,
            threads: u16::try_from((parallelism / 4).clamp(1, 4)).unwrap_or(1),
            passages: PassageIndex::default(),
            state: Mutex::new(State {
                index: IndexState::Off,
                error: None,
                embedder: None,
                last_use: Instant::now(),
            }),
            loading: tokio::sync::Mutex::new(()),
            maintenance: tokio::sync::Mutex::new(()),
            maintenance_waiters: AtomicUsize::new(0),
            wake: Notify::new(),
            stopped: AtomicBool::new(false),
            on_change: OnceLock::new(),
        })
    }

    pub fn on_change(&self, notify: OnChange) {
        self.installer.on_change(Arc::clone(&notify));
        let _ = self.on_change.set(notify);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn installed(&self) -> bool {
        self.installer.installed()
    }

    /// The one model installer this host's history owns.
    pub fn installer(&self) -> &Arc<Installer> {
        &self.installer
    }

    pub fn threads(&self) -> u16 {
        self.threads
    }

    async fn enabled(&self, db: &Database) -> bool {
        crate::settings::read::<SemanticSearchSettings>(db)
            .await
            .is_ok_and(|settings| settings.enabled)
            && self.installed()
    }

    /// Ends the embedding loop after the conversation it is embedding.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        // Close admission under the install slot before cancelling, so a
        // request that already resolved this service cannot start one later.
        self.installer.close();
        self.wake.notify_one();
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// History changed or the setting did: look at the queue again.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub fn index_state(&self) -> (IndexState, Option<String>) {
        let state = self.state();
        (state.index, state.error.clone())
    }

    pub async fn counts(&self) -> Option<EmbeddingCounts> {
        self.history.reader().embedding_counts().await.ok()
    }

    fn maintenance_wanted(&self) -> bool {
        self.maintenance_waiters.load(Ordering::SeqCst) > 0
    }

    fn keep_indexing(&self) -> bool {
        !self.is_stopped() && !self.maintenance_wanted()
    }

    fn wait_for_maintenance(&self) -> MaintenanceWait<'_> {
        MaintenanceWait::new(&self.maintenance_waiters)
    }

    /// Drops every passage and vector and queues all history again. The
    /// worker must be on with a verified model, as TypeScript's rebuild.
    pub async fn rebuild(&self, db: &Database) -> Result<u64, String> {
        if !self.enabled(db).await {
            return Err("Turn on semantic search to rebuild its index".to_owned());
        }
        let _waiting = self.wait_for_maintenance();
        let _maintenance = self.maintenance.lock().await;
        if !self.enabled(db).await {
            return Err("Turn on semantic search to rebuild its index".to_owned());
        }
        let queued = self
            .history
            .writer()
            .rebuild_embeddings()
            .await
            .map_err(|error| error.to_string())?;
        self.set(IndexState::Indexing, None);
        self.wake();
        Ok(queued)
    }

    /// Removes the model and every stored vector. History remains. Turning
    /// the setting off first stops the loop taking new work; the maintenance
    /// lock waits for an embed step, and the installer slot waits for and
    /// cancels a live install before deleting its directory.
    pub async fn remove(&self, app: &App) -> Result<(), String> {
        let _waiting = self.wait_for_maintenance();
        let _maintenance = self.maintenance.lock().await;
        crate::settings::update(app, SemanticSearchSettings { enabled: false })
            .await
            .map_err(|error| error.to_string())?;
        self.installer
            .remove()
            .await
            .map_err(|error| error.to_string())?;
        self.history
            .writer()
            .clear_embeddings()
            .await
            .map_err(|error| error.to_string())?;
        self.unload();
        self.set(IndexState::Off, None);
        self.wake();
        Ok(())
    }

    fn set(&self, index: IndexState, error: Option<String>) {
        let changed = {
            let mut state = self.state();
            let changed = state.index != index || state.error != error;
            state.index = index;
            state.error = error;
            changed
        };
        if changed && let Some(notify) = self.on_change.get() {
            notify();
        }
    }

    /// The model, loading it if needed. `None` when it is off or failed.
    async fn embedder(&self, db: &Database) -> Option<Arc<Embedder>> {
        if let Some(embedder) = self.state().embedder.clone() {
            return Some(embedder);
        }
        let _loading = self.loading.lock().await;
        let _maintenance = self.maintenance.lock().await;
        if let Some(embedder) = self.state().embedder.clone() {
            return Some(embedder);
        }
        if !self.enabled(db).await || self.maintenance_wanted() {
            return None;
        }
        self.set(IndexState::Loading, None);
        let model = self.model.clone();
        let threads = self.threads;
        let loaded = tokio::task::spawn_blocking(move || Embedder::load(&model, threads)).await;
        match loaded {
            Ok(Ok(embedder)) => {
                let mut state = self.state();
                state.embedder = Some(embedder.clone());
                state.last_use = Instant::now();
                Some(embedder)
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "the embedding model could not load");
                self.set(IndexState::Error, Some(error.to_string()));
                None
            }
            Err(error) => {
                tracing::warn!(%error, "loading the embedding model panicked");
                self.set(IndexState::Error, Some(error.to_string()));
                None
            }
        }
    }

    fn unload(&self) {
        self.state().embedder = None;
    }

    /// The query and passages for a hybrid search, or `None` when semantic
    /// search is off or can't embed the query within [`SEMANTIC_TIMEOUT`].
    /// A model still loading at the deadline keeps loading for the next
    /// search.
    pub async fn query(
        self: &Arc<Self>,
        db: &Database,
        text: &str,
    ) -> Option<(Vec<f32>, Instant)> {
        if !self.enabled(db).await {
            return None;
        }
        let deadline = Instant::now() + SEMANTIC_TIMEOUT;
        let this = self.clone();
        let db = db.clone();
        let load = tokio::spawn(async move { this.embedder(&db).await });
        let embedder = tokio::time::timeout_at(deadline, load).await.ok()?.ok()??;
        self.state().last_use = Instant::now();
        let vector = embedder.query_vector(text, deadline).await?;
        Some((vector, deadline))
    }

    pub fn semantic_query<'a>(&'a self, vector: &'a [f32], deadline: Instant) -> SemanticQuery<'a> {
        SemanticQuery {
            index: &self.passages,
            vector,
            deadline,
        }
    }

    /// Embeds history until [`Semantic::stop`].
    pub async fn run(self: Arc<Self>, db: Database) {
        let mut reconciled = false;
        while !self.is_stopped() {
            if !self.enabled(&db).await {
                self.unload();
                self.set(IndexState::Off, None);
                reconciled = false;
                self.sleep(IDLE_POLL).await;
                continue;
            }
            if !reconciled {
                let _maintenance = self.maintenance.lock().await;
                if !self.enabled(&db).await || self.maintenance_wanted() {
                    continue;
                }
                match self.history.writer().reconcile_embeddings().await {
                    Ok(_) => reconciled = true,
                    Err(error) => {
                        self.failed(&error).await;
                        continue;
                    }
                }
            }
            // An unloaded model stays unloaded until there's work for it.
            let loaded = self.state().embedder.is_some();
            if !loaded
                && self
                    .counts()
                    .await
                    .is_some_and(|counts| counts.pending == 0)
            {
                self.rest(IndexState::Idle, IDLE_POLL).await;
                continue;
            }
            let Some(embedder) = self.embedder(&db).await else {
                // Loading failed; try again later or when woken.
                self.sleep(UNLOAD_AFTER).await;
                continue;
            };
            let step = {
                let _maintenance = self.maintenance.lock().await;
                if !self.enabled(&db).await || self.maintenance_wanted() {
                    continue;
                }
                self.history
                    .embed_next(&embedder, || self.keep_indexing())
                    .await
            };
            drop(embedder);
            match step {
                Ok(IndexStep::Idle) => {
                    if let Err(error) = self.history.writer().collect_embedding_garbage().await {
                        tracing::debug!(%error, "collecting unused vectors failed");
                    }
                    self.rest(IndexState::Idle, IDLE_POLL).await;
                }
                Ok(IndexStep::Waiting) => self.rest(IndexState::Waiting, WAITING_POLL).await,
                Ok(_) => {
                    self.state().last_use = Instant::now();
                    self.set(IndexState::Indexing, None);
                }
                Err(error) => self.failed(&error).await,
            }
        }
    }

    async fn failed(&self, error: &patterm_history::Error) {
        if error.is_busy() {
            self.sleep(BUSY_RETRY).await;
            return;
        }
        tracing::warn!(%error, "semantic indexing failed");
        self.set(IndexState::Error, Some(error.to_string()));
        self.sleep(IDLE_POLL).await;
    }

    /// Waits for more work, unloading the model once it has idled long
    /// enough.
    async fn rest(&self, index: IndexState, poll: Duration) {
        {
            let mut state = self.state();
            if state.last_use.elapsed() >= UNLOAD_AFTER {
                state.embedder = None;
            }
        }
        self.set(index, None);
        self.sleep(poll).await;
    }

    async fn sleep(&self, duration: Duration) {
        let _ = tokio::time::timeout(duration, self.wake.notified()).await;
    }
}

/// Counts a request waiting for the maintenance lock until it acquires or is
/// dropped, so an abandoned HTTP request restores the embed loop.
struct MaintenanceWait<'a>(&'a AtomicUsize);

impl<'a> MaintenanceWait<'a> {
    fn new(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for MaintenanceWait<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_history::Options;

    #[tokio::test]
    async fn a_state_change_announces_the_semantic_topic_once() {
        let directory = tempfile::tempdir().expect("directory");
        let history = Arc::new(
            History::open(&directory.path().join("history.db"), Options::default())
                .await
                .expect("history"),
        );
        let semantic = Semantic::new(history, directory.path());
        let bus = crate::events::Events::default();
        let events = bus.fake();
        semantic.on_change(Arc::new(move || {
            bus.record_if_faked(&crate::events::DataChanged {
                topics: vec![ChangeTopic::SemanticSearch],
            });
        }));
        semantic.set(IndexState::Loading, None);
        tokio::time::timeout(Duration::from_secs(2), async {
            while events.dispatched::<crate::events::DataChanged>().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the transition announced");
        events.assert_dispatched_times::<crate::events::DataChanged>(1);

        semantic.set(IndexState::Loading, None);
        tokio::time::sleep(Duration::from_millis(50)).await;
        events.assert_dispatched_times::<crate::events::DataChanged>(1);
    }

    #[tokio::test]
    async fn a_waiting_maintenance_request_pauses_indexing_until_it_leaves() {
        let directory = tempfile::tempdir().expect("directory");
        let history = Arc::new(
            History::open(&directory.path().join("history.db"), Options::default())
                .await
                .expect("history"),
        );
        let semantic = Semantic::new(history, directory.path());
        assert!(semantic.keep_indexing());
        let waiting = semantic.wait_for_maintenance();
        assert!(!semantic.keep_indexing());
        drop(waiting);
        assert!(semantic.keep_indexing());
        semantic.stop();
        assert!(!semantic.keep_indexing());
    }
}
