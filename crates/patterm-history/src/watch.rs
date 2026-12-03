//! Watches history sources and asks for an import once they have been quiet
//! for a while, as the TypeScript `AgentHistoryWatcherService` did. A source
//! directory is watched recursively; a missing one is watched through its
//! nearest existing ancestor until it appears.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::ingest::{ImportRequest, Trigger};
use crate::js;
use crate::read::Provider;
use crate::sources::{Source, SourceKind, path_string};

/// A changed root is checked again after this, in case it moved.
const RESCAN_DELAY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct WatchOptions {
    /// Quiet time before an import.
    pub debounce: Duration,
    /// Quiet time for an OpenCode database, when it differs.
    pub opencode_debounce: Option<Duration>,
    /// Active agents write constantly, so an import waits at most this long.
    pub max_wait: Duration,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            debounce: Duration::from_secs(30),
            opencode_debounce: None,
            max_wait: Duration::from_secs(120),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceWatch {
    pub provider: Provider,
    pub path: String,
    pub exists: bool,
    pub watched_paths: Vec<String>,
    pub missing: bool,
    pub degraded: bool,
    pub last_event_at: Option<String>,
    pub last_scheduled_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchStatus {
    pub source_count: usize,
    pub watched_path_count: usize,
    pub missing_count: usize,
    pub degraded_count: usize,
    pub sources: Vec<SourceWatch>,
}

enum Signal {
    Changed(usize),
    Failed(usize, String),
    Flush(Provider),
}

/// Watches until dropped. Import requests go to the channel it was started
/// with; the server queues them.
pub struct HistoryWatcher {
    signals: mpsc::UnboundedSender<Signal>,
    status: Arc<Mutex<Vec<SourceWatch>>>,
    task: tokio::task::JoinHandle<()>,
}

impl HistoryWatcher {
    /// Watches the sources enabled for watching. Must run inside a Tokio
    /// runtime.
    pub fn start(
        sources: Vec<Source>,
        imports: mpsc::UnboundedSender<ImportRequest>,
        options: WatchOptions,
    ) -> Self {
        let (signals, receiver) = mpsc::unbounded_channel();
        let status = Arc::new(Mutex::new(Vec::new()));
        let mut state = State {
            watched: sources.into_iter().map(Watched::new).collect(),
            signals: signals.clone(),
            status: status.clone(),
            imports,
            options,
        };
        for index in 0..state.watched.len() {
            state.install(index);
        }
        state.publish();
        let task = tokio::spawn(state.run(receiver));
        Self {
            signals,
            status,
            task,
        }
    }

    /// Imports a provider's sources now, when an Integrated turn ends and its
    /// native file holds the whole turn. A pending debounced import still
    /// runs, since a harness can finish writing after it reports the end.
    pub fn flush(&self, provider: Provider) {
        let _ = self.signals.send(Signal::Flush(provider));
    }

    pub fn status(&self) -> WatchStatus {
        let sources = self
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        WatchStatus {
            source_count: sources.len(),
            watched_path_count: sources
                .iter()
                .map(|source| source.watched_paths.len())
                .sum(),
            missing_count: sources.iter().filter(|source| source.missing).count(),
            degraded_count: sources.iter().filter(|source| source.degraded).count(),
            sources,
        }
    }
}

impl Drop for HistoryWatcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Watched {
    source: Source,
    watcher: Option<RecommendedWatcher>,
    root: Option<PathBuf>,
    recursive: bool,
    degraded: bool,
    last_error: Option<String>,
    last_event_at: Option<String>,
    last_scheduled_at: Option<String>,
    import_at: Option<Instant>,
    pending_since: Option<Instant>,
    rescan_at: Option<Instant>,
}

impl Watched {
    fn new(source: Source) -> Self {
        Self {
            source,
            watcher: None,
            root: None,
            recursive: false,
            degraded: false,
            last_error: None,
            last_event_at: None,
            last_scheduled_at: None,
            import_at: None,
            pending_since: None,
            rescan_at: None,
        }
    }
}

struct State {
    watched: Vec<Watched>,
    signals: mpsc::UnboundedSender<Signal>,
    status: Arc<Mutex<Vec<SourceWatch>>>,
    imports: mpsc::UnboundedSender<ImportRequest>,
    options: WatchOptions,
}

impl State {
    async fn run(mut self, mut receiver: mpsc::UnboundedReceiver<Signal>) {
        loop {
            let next = self
                .watched
                .iter()
                .flat_map(|watched| [watched.import_at, watched.rescan_at])
                .flatten()
                .min();
            let signal = match next {
                Some(at) => tokio::select! {
                    signal = receiver.recv() => signal,
                    () = tokio::time::sleep_until(at) => {
                        self.fire_due();
                        continue;
                    }
                },
                None => receiver.recv().await,
            };
            let Some(signal) = signal else { return };
            let now = Instant::now();
            match signal {
                Signal::Changed(index) => {
                    let watched = &mut self.watched[index];
                    // A recursive root sees its subdirectories; anything else
                    // may need a new root.
                    if !watched.recursive || !Path::new(&watched.source.path).exists() {
                        watched.rescan_at = Some(now + RESCAN_DELAY);
                    }
                    let stamp = Some(js::now_iso());
                    watched.last_event_at.clone_from(&stamp);
                    watched.last_scheduled_at = stamp;
                    let since = *watched.pending_since.get_or_insert(now);
                    let debounce = match (watched.source.kind, self.options.opencode_debounce) {
                        (SourceKind::OpencodeDb, Some(debounce)) => debounce,
                        _ => self.options.debounce,
                    };
                    let latest = since + self.options.max_wait;
                    watched.import_at = Some((now + debounce).min(latest.max(now)));
                }
                Signal::Failed(index, error) => {
                    let watched = &mut self.watched[index];
                    watched.watcher = None;
                    watched.root = None;
                    watched.degraded = true;
                    watched.last_error = Some(error);
                    watched.rescan_at = Some(now + RESCAN_DELAY);
                }
                Signal::Flush(provider) => {
                    for index in 0..self.watched.len() {
                        if self.watched[index].source.provider == provider {
                            self.watched[index].rescan_at = Some(now + RESCAN_DELAY);
                            self.request(index);
                        }
                    }
                }
            }
            self.publish();
        }
    }

    fn fire_due(&mut self) {
        let now = Instant::now();
        for index in 0..self.watched.len() {
            if self.watched[index].import_at.is_some_and(|at| at <= now) {
                self.watched[index].import_at = None;
                self.watched[index].pending_since = None;
                self.request(index);
            }
            if self.watched[index].rescan_at.is_some_and(|at| at <= now) {
                self.watched[index].rescan_at = None;
                self.install(index);
            }
        }
        self.publish();
    }

    fn request(&self, index: usize) {
        let source = &self.watched[index].source;
        let _ = self.imports.send(ImportRequest {
            provider: Some(source.provider),
            path: Some(source.path.clone()),
            project_id: None,
            trigger: Trigger::Watcher,
        });
    }

    /// Watches the source's directory, or the nearest existing directory
    /// above it, unless that is already watched.
    fn install(&mut self, index: usize) {
        let watched = &mut self.watched[index];
        let Some((root, recursive)) = watch_root(Path::new(&watched.source.path)) else {
            watched.watcher = None;
            watched.root = None;
            return;
        };
        if watched.watcher.is_some()
            && watched.root.as_deref() == Some(root.as_path())
            && watched.recursive == recursive
        {
            return;
        }
        watched.watcher = None;
        watched.root = None;
        let signals = self.signals.clone();
        let handler = move |event: notify::Result<notify::Event>| {
            let signal = match event {
                // Reads, including the importer's own, are not changes.
                Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
                Ok(_) => Signal::Changed(index),
                Err(error) => Signal::Failed(index, error.to_string()),
            };
            let _ = signals.send(signal);
        };
        let mode = if recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        let installed = RecommendedWatcher::new(handler, notify::Config::default())
            .and_then(|mut watcher| watcher.watch(&root, mode).map(|()| watcher));
        match installed {
            Ok(watcher) => {
                watched.watcher = Some(watcher);
                watched.root = Some(root);
                watched.recursive = recursive;
                watched.degraded = false;
                watched.last_error = None;
            }
            // Watching is best effort; manual and startup imports still run.
            Err(error) => {
                watched.degraded = true;
                watched.last_error = Some(error.to_string());
            }
        }
    }

    fn publish(&self) {
        let sources = self
            .watched
            .iter()
            .map(|watched| {
                let exists = Path::new(&watched.source.path).exists();
                SourceWatch {
                    provider: watched.source.provider,
                    path: watched.source.path.clone(),
                    exists,
                    watched_paths: watched
                        .root
                        .as_deref()
                        .map(path_string)
                        .into_iter()
                        .collect(),
                    missing: !exists,
                    degraded: watched.degraded,
                    last_event_at: watched.last_event_at.clone(),
                    last_scheduled_at: watched.last_scheduled_at.clone(),
                    last_error: watched.last_error.clone(),
                }
            })
            .collect();
        *self
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = sources;
    }
}

/// The directory to watch for a source and whether to watch it recursively:
/// a file's directory, the source directory itself, or the nearest ancestor
/// that exists.
fn watch_root(source: &Path) -> Option<(PathBuf, bool)> {
    let existing = source.ancestors().find(|path| path.exists())?;
    let meta = std::fs::metadata(existing).ok()?;
    if meta.is_file() {
        return Some((existing.parent()?.to_path_buf(), false));
    }
    Some((existing.to_path_buf(), existing == source && meta.is_dir()))
}
