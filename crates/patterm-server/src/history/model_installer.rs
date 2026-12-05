//! The pinned embedding model's local installer: stream the one GGUF, check
//! its size and SHA-256, then publish it beside a marker. The setting, routes
//! and the index loop are wired separately; this file only owns the file.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use laravel::http::client;
use nix::libc;
use patterm_history::semantic::{
    MODEL_BYTES, MODEL_FILE, MODEL_ID, MODEL_SHA256, MODEL_URL, model_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::watch;

const MARKER: &str = "installed.json";
/// A marker is a few hundred bytes; anything larger is not ours.
const MARKER_LIMIT: u64 = 4096;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);
const READ_CHUNK: usize = 64 * 1024;

#[cfg(test)]
type InstalledProbe = Arc<dyn Fn() + Send + Sync>;
pub(crate) type InstallResult = Result<(), InstallError>;

/// What the installer is doing. Only `Installed` means the bytes were checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum InstallState {
    Absent,
    Downloading {
        #[serde(rename = "receivedBytes")]
        received_bytes: u64,
        #[serde(rename = "totalBytes")]
        total_bytes: u64,
    },
    Verifying,
    Installed,
    Error {
        error: String,
    },
}

/// The one model this build installs. Tests replace the URL with a loopback
/// fixture; nothing outside this module can build a manifest.
#[derive(Clone, Debug)]
struct Manifest {
    id: String,
    file_name: String,
    url: String,
    bytes: u64,
    sha256: String,
}

impl Manifest {
    fn pinned() -> Self {
        Self {
            id: MODEL_ID.to_owned(),
            file_name: MODEL_FILE.to_owned(),
            url: MODEL_URL.to_owned(),
            bytes: MODEL_BYTES,
            sha256: MODEL_SHA256.to_owned(),
        }
    }
}

#[derive(Clone, Debug, thiserror::Error)]
pub(crate) enum InstallError {
    #[error("the model download was cancelled")]
    Cancelled,
    #[error("the model install stopped before it finished")]
    Aborted,
    #[error("the model installer is closed")]
    Closed,
    #[error("the model is already being removed")]
    Removing,
    #[error("the model download failed: {0}")]
    Http(String),
    #[error("the model download failed with HTTP {0}")]
    Status(u16),
    #[error("the download is {declared} bytes; expected {expected}")]
    Length { declared: u64, expected: u64 },
    #[error("the download is larger than the pinned model")]
    TooLarge,
    #[error("the download stopped at {received} of {expected} bytes")]
    Short { received: u64, expected: u64 },
    #[error("the downloaded model does not match its pinned SHA-256")]
    Digest,
    #[error("the model path is not a regular file")]
    NotRegular,
    #[error("the model file could not be written: {0}")]
    Io(String),
    #[error("the model marker could not be written: {0}")]
    Marker(String),
}

impl From<std::io::Error> for InstallError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Marker {
    id: String,
    sha256: String,
    bytes: u64,
    #[serde(default)]
    installed_at: Option<String>,
}

/// One shared install. Duplicate callers follow the same result; cancelling
/// reaches whichever step is running.
struct Operation {
    cancel: watch::Sender<bool>,
    done: watch::Sender<Option<InstallResult>>,
}

#[derive(Default)]
struct Slot {
    operation: Option<Arc<Operation>>,
    /// Closed once history stops, so a resolved service can never start a
    /// later install.
    closed: bool,
    /// A removal owns the directory until it finishes, so no install can
    /// start beside it.
    removing: bool,
}

struct Inner {
    directory: PathBuf,
    path: PathBuf,
    manifest: Manifest,
    current: Mutex<InstallState>,
    operation: Mutex<Slot>,
    /// A test pause inside the bounded installed probe, so the ordering
    /// between a probe and the guarded slot transition can be observed.
    #[cfg(test)]
    probe: Mutex<Option<InstalledProbe>>,
}

pub struct Installer {
    inner: Arc<Inner>,
}

impl Installer {
    pub fn new(data_dir: &Path) -> Self {
        let path = model_path(data_dir);
        let directory = path
            .parent()
            .map_or_else(|| data_dir.to_path_buf(), Path::to_path_buf);
        Self::with_manifest(directory, Manifest::pinned())
    }

    fn with_manifest(directory: PathBuf, manifest: Manifest) -> Self {
        let path = directory.join(&manifest.file_name);
        let current = if installed_on_disk(&directory, &path, &manifest) {
            InstallState::Installed
        } else {
            InstallState::Absent
        };
        Self {
            inner: Arc::new(Inner {
                directory,
                path,
                manifest,
                current: Mutex::new(current),
                operation: Mutex::new(Slot::default()),
                #[cfg(test)]
                probe: Mutex::new(None),
            }),
        }
    }

    pub fn state(&self) -> InstallState {
        self.inner
            .current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn installed(&self) -> bool {
        installed_on_disk(
            &self.inner.directory,
            &self.inner.path,
            &self.inner.manifest,
        )
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Starts an install without waiting for it, for the owner's route. A
    /// valid install is left alone, and the work is owned by a Laravel task.
    /// Returns whether an operation was begun (or joined); a closed installer
    /// refuses even when the caller already holds this instance.
    pub fn start(&self) -> bool {
        if self.installed() {
            return false;
        }
        self.begin().is_some()
    }

    /// Waits until the install that is running now settles. Used when
    /// history stops so a download cannot outlive the service.
    pub async fn settled(&self) {
        let done = self
            .inner
            .operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .operation
            .as_ref()
            .map(|operation| operation.done.subscribe());
        let Some(mut done) = done else {
            return;
        };
        if done.borrow().is_some() {
            return;
        }
        while done.changed().await.is_ok() {
            if done.borrow().is_some() {
                return;
            }
        }
    }

    /// Closes admission and cancels the running install atomically, so a
    /// request holding an already resolved service cannot begin after the
    /// shutdown has started. Existing `cancel` and `settled` still work.
    pub(crate) fn close(&self) {
        let mut slot = self
            .inner
            .operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.closed = true;
        if let Some(operation) = slot.operation.as_ref() {
            operation.cancel.send_replace(true);
        }
    }

    /// Removes the model directory, cancelling and waiting for any install
    /// that owns it. The slot refuses a new install until this finishes.
    pub(crate) async fn remove(&self) -> InstallResult {
        let operation = {
            let mut slot = self
                .inner
                .operation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.closed {
                return Err(InstallError::Closed);
            }
            if slot.removing {
                return Err(InstallError::Removing);
            }
            slot.removing = true;
            slot.operation.clone()
        };
        let guard = RemovingGuard {
            inner: Arc::clone(&self.inner),
        };
        if let Some(operation) = operation {
            operation.cancel.send_replace(true);
            let mut done = operation.done.subscribe();
            while done.borrow().is_none() {
                if done.changed().await.is_err() {
                    break;
                }
            }
        }
        let result = self.inner.remove_directory().await;
        self.inner.set(if result.is_ok() || !self.installed() {
            InstallState::Absent
        } else {
            InstallState::Installed
        });
        drop(guard);
        result
    }

    /// Stops the shared install; the worker removes its partial file and
    /// settles the state as `Absent`.
    pub fn cancel(&self) {
        let slot = self
            .inner
            .operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(operation) = slot.operation.as_ref() {
            operation.cancel.send_replace(true);
        }
    }

    fn begin(&self) -> Option<Arc<Operation>> {
        let mut slot = self
            .inner
            .operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.closed || slot.removing {
            return None;
        }
        if let Some(operation) = slot.operation.as_ref() {
            return Some(Arc::clone(operation));
        }
        let (cancel, _) = watch::channel(false);
        let (done, _) = watch::channel::<Option<InstallResult>>(None);
        let operation = Arc::new(Operation { cancel, done });
        slot.operation = Some(Arc::clone(&operation));
        drop(slot);
        // Report the download the caller just started before the worker
        // polls, as the TypeScript installer does, so a polling client keeps
        // reading progress.
        self.inner.set(InstallState::Downloading {
            received_bytes: 0,
            total_bytes: self.inner.manifest.bytes,
        });
        let guard = OperationGuard {
            inner: Arc::clone(&self.inner),
            operation: Arc::clone(&operation),
            armed: true,
        };
        let inner = Arc::clone(&self.inner);
        let worker = Arc::clone(&operation);
        drop(laravel::task::spawn(async move {
            inner.run(worker, guard).await;
        }));
        Some(operation)
    }
}

impl Inner {
    fn installed(&self) -> bool {
        #[cfg(test)]
        if let Some(probe) = self
            .probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            probe();
        }
        installed_on_disk(&self.directory, &self.path, &self.manifest)
    }

    async fn run(self: Arc<Self>, operation: Arc<Operation>, guard: OperationGuard) {
        let mut cancelled = operation.cancel.subscribe();
        let result = self.perform(&mut cancelled).await;
        let state = match &result {
            Ok(()) => InstallState::Installed,
            Err(InstallError::Cancelled) => InstallState::Absent,
            Err(error) => InstallState::Error {
                error: error.to_string(),
            },
        };
        self.set(state);
        self.finish(&operation, result);
        // Only normal completion disarms; an abort before this point settles
        // as Aborted and leaves no stuck operation.
        guard.disarm();
    }

    async fn perform(self: &Arc<Self>, cancelled: &mut watch::Receiver<bool>) -> InstallResult {
        if self.installed() {
            return Ok(());
        }
        if cancelled_now(cancelled) {
            return Err(InstallError::Cancelled);
        }
        self.private_directory().await?;
        if cancelled_now(cancelled) {
            return Err(InstallError::Cancelled);
        }
        if self.adopt_existing(cancelled).await? {
            return Ok(());
        }
        self.download(cancelled).await
    }

    async fn private_directory(&self) -> std::io::Result<()> {
        tokio::fs::create_dir_all(&self.directory).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            tokio::fs::set_permissions(&self.directory, std::fs::Permissions::from_mode(0o700))
                .await?;
        }
        Ok(())
    }

    /// A valid file already in place, such as one the TypeScript installer
    /// wrote before its marker, is adopted without downloading it again. The
    /// bytes are read through one checked regular descriptor and counted, so
    /// a symlink, FIFO or growing file cannot redirect or overrun the read.
    async fn adopt_existing(
        self: &Arc<Self>,
        cancelled: &mut watch::Receiver<bool>,
    ) -> Result<bool, InstallError> {
        let file = match open_regular(&self.path).await {
            Ok(file) => file,
            Err(OpenError::Missing) => return Ok(false),
            Err(OpenError::NotRegular) => return Err(InstallError::NotRegular),
            Err(OpenError::Io(error)) => return Err(error.into()),
        };
        if file.metadata().await?.len() != self.manifest.bytes {
            return Ok(false);
        }
        if cancelled_now(cancelled) {
            return Err(InstallError::Cancelled);
        }
        self.set(InstallState::Verifying);
        let mut file = file;
        let mut buffer = vec![0u8; READ_CHUNK];
        let mut hash = Sha256::new();
        let mut received = 0u64;
        loop {
            if cancelled_now(cancelled) {
                return Err(InstallError::Cancelled);
            }
            let read = tokio::select! {
                signal = cancelled.changed() => {
                    if signal.is_err() || cancelled_now(cancelled) {
                        return Err(InstallError::Cancelled);
                    }
                    continue;
                }
                read = file.read(&mut buffer) => read?,
            };
            if read == 0 {
                break;
            }
            received += read as u64;
            if received > self.manifest.bytes {
                return Ok(false);
            }
            hash.update(&buffer[..read]);
        }
        if received != self.manifest.bytes
            || format!("{:x}", hash.finalize()) != self.manifest.sha256
        {
            return Ok(false);
        }
        if cancelled_now(cancelled) {
            return Err(InstallError::Cancelled);
        }
        self.write_marker(received).await?;
        Ok(true)
    }

    async fn download(self: &Arc<Self>, cancelled: &mut watch::Receiver<bool>) -> InstallResult {
        let _ = tokio::fs::remove_file(self.directory.join(MARKER)).await;
        let partial = self.directory.join(format!(
            ".{}.{}.partial",
            self.manifest.file_name,
            uuid::Uuid::new_v4()
        ));
        let mut guard = PartialFile {
            path: partial.clone(),
            inner: Arc::clone(self),
            armed: true,
        };
        let result = self.fetch(&partial, cancelled).await;
        if result.is_ok() {
            guard.disarm();
        }
        drop(guard);
        result
    }

    async fn fetch(
        self: &Arc<Self>,
        partial: &Path,
        cancelled: &mut watch::Receiver<bool>,
    ) -> InstallResult {
        self.set(InstallState::Downloading {
            received_bytes: 0,
            total_bytes: self.manifest.bytes,
        });
        let response = tokio::select! {
            _ = wait_cancelled(cancelled) => return Err(InstallError::Cancelled),
            response = client::get(&self.manifest.url).stream() => {
                response.map_err(|error| InstallError::Http(error.to_string()))?
            }
        };
        if !response.successful() {
            return Err(InstallError::Status(response.status().as_u16()));
        }
        let declared = response
            .header("content-length")
            .and_then(|length| length.parse::<u64>().ok())
            .filter(|length| *length > 0);
        if let Some(declared) = declared
            && declared != self.manifest.bytes
        {
            return Err(InstallError::Length {
                declared,
                expected: self.manifest.bytes,
            });
        }
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let mut file = options.open(partial).await?;
        let mut hash = Sha256::new();
        let mut received = 0u64;
        let mut reported = Instant::now();
        let mut chunks = response.chunks();
        loop {
            if cancelled_now(cancelled) {
                return Err(InstallError::Cancelled);
            }
            let chunk = tokio::select! {
                signal = cancelled.changed() => {
                    if signal.is_err() || cancelled_now(cancelled) {
                        return Err(InstallError::Cancelled);
                    }
                    continue;
                }
                chunk = chunks.next() => chunk,
            };
            let Some(chunk) = chunk else {
                break;
            };
            let chunk = chunk.map_err(|error| InstallError::Http(error.to_string()))?;
            received += chunk.len() as u64;
            if received > self.manifest.bytes {
                return Err(InstallError::TooLarge);
            }
            hash.update(&chunk);
            file.write_all(&chunk).await?;
            if reported.elapsed() >= PROGRESS_INTERVAL {
                reported = Instant::now();
                self.set(InstallState::Downloading {
                    received_bytes: received,
                    total_bytes: self.manifest.bytes,
                });
            }
        }
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        self.set(InstallState::Verifying);
        if received != self.manifest.bytes {
            return Err(InstallError::Short {
                received,
                expected: self.manifest.bytes,
            });
        }
        if format!("{:x}", hash.finalize()) != self.manifest.sha256 {
            return Err(InstallError::Digest);
        }
        if cancelled_now(cancelled) {
            return Err(InstallError::Cancelled);
        }
        let _ = tokio::fs::remove_file(&self.path).await;
        tokio::fs::rename(partial, &self.path).await?;
        self.write_marker(received).await?;
        Ok(())
    }

    async fn remove_directory(&self) -> InstallResult {
        match tokio::fs::remove_dir_all(&self.directory).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    async fn write_marker(&self, bytes: u64) -> Result<(), InstallError> {
        let content = serde_json::to_vec(&Marker {
            id: self.manifest.id.clone(),
            sha256: self.manifest.sha256.clone(),
            bytes,
            installed_at: Some(crate::time::now_iso()),
        })
        .map_err(|error| InstallError::Marker(error.to_string()))?;
        let temporary = self
            .directory
            .join(format!(".{}.{}.tmp", MARKER, uuid::Uuid::new_v4()));
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let mut guard = MarkerTemp {
            path: temporary.clone(),
        };
        let mut file = options.open(&temporary).await?;
        file.write_all(&content).await?;
        file.sync_all().await?;
        drop(file);
        tokio::fs::rename(&temporary, self.directory.join(MARKER)).await?;
        guard.disarm();
        Ok(())
    }

    fn set(&self, state: InstallState) {
        // Progress ticks keep the same variant; only a status change wakes
        // clients. The panel polls progress while an install is active.
        let changed = {
            let mut current = self
                .current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = std::mem::discriminant(&*current) != std::mem::discriminant(&state);
            *current = state;
            changed
        };
        if changed {
            crate::history::announce_semantic_search();
        }
    }

    /// Settles an operation whose worker was dropped before it could finish,
    /// including one that was never polled. The bounded disk probe runs first,
    /// while this operation still owns the slot; the terminal state and the
    /// release then happen together under one identity check, so a retry
    /// cannot start and be overwritten by a stale abort. The abort is stored
    /// for current and late followers.
    fn abort(&self, operation: &Arc<Operation>) {
        let state = if self.installed() {
            InstallState::Installed
        } else {
            InstallState::Absent
        };
        {
            let mut slot = self
                .operation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot
                .operation
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, operation))
            {
                slot.operation.take();
                *self
                    .current
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
            }
        }
        operation
            .done
            .send_replace(Some(Err(InstallError::Aborted)));
    }

    fn finish(&self, operation: &Arc<Operation>, result: InstallResult) {
        let mut slot = self
            .operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot
            .operation
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, operation))
        {
            slot.operation.take();
        }
        drop(slot);
        operation.done.send_replace(Some(result));
    }
}

struct RemovingGuard {
    inner: Arc<Inner>,
}

impl Drop for RemovingGuard {
    fn drop(&mut self) {
        let mut slot = self
            .inner
            .operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.removing = false;
    }
}

/// Owns an operation from the moment it is published. If the worker future is
/// dropped before normal completion, including before its first poll, this
/// releases the slot and stores an abort for every follower. Normal completion
/// consumes it with [`disarm`](Self::disarm).
struct OperationGuard {
    inner: Arc<Inner>,
    operation: Arc<Operation>,
    armed: bool,
}

impl OperationGuard {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        if self.armed {
            self.inner.abort(&self.operation);
        }
    }
}

/// A marker temp removes itself if the rename never happens, so a failed
/// publish leaves no `.tmp` file beside the verified model.
struct MarkerTemp {
    path: PathBuf,
}

impl MarkerTemp {
    fn disarm(&mut self) {
        self.path = PathBuf::new();
    }
}

impl Drop for MarkerTemp {
    fn drop(&mut self) {
        if !self.path.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// The partial file removes itself if the worker is dropped before it settles
/// the operation, such as when the runtime stops mid-download.
struct PartialFile {
    path: PathBuf,
    inner: Arc<Inner>,
    armed: bool,
}

impl PartialFile {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let _ = std::fs::remove_file(&self.path);
        self.inner.set(InstallState::Absent);
    }
}

fn cancelled_now(cancelled: &watch::Receiver<bool>) -> bool {
    *cancelled.borrow()
}

async fn wait_cancelled(cancelled: &mut watch::Receiver<bool>) -> bool {
    if cancelled_now(cancelled) {
        return true;
    }
    match cancelled.changed().await {
        Ok(()) => cancelled_now(cancelled),
        Err(_) => true,
    }
}

enum OpenError {
    Missing,
    NotRegular,
    Io(std::io::Error),
}

fn open_error(error: std::io::Error) -> OpenError {
    match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => OpenError::Missing,
        _ if error.raw_os_error() == Some(libc::ELOOP) => OpenError::NotRegular,
        _ => OpenError::Io(error),
    }
}

/// `O_NOFOLLOW` refuses a symlink swapped in at the leaf and `O_NONBLOCK`
/// keeps a swapped-in FIFO from blocking the open. The type and length come
/// from the opened descriptor, never a separate path lookup.
async fn open_regular(path: &Path) -> Result<tokio::fs::File, OpenError> {
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .await
        .map_err(open_error)?;
    if !file.metadata().await.map_err(OpenError::Io)?.is_file() {
        return Err(OpenError::NotRegular);
    }
    Ok(file)
}

fn read_marker(directory: &Path) -> Result<Vec<u8>, OpenError> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join(MARKER))
        .map_err(open_error)?;
    if !file.metadata().map_err(OpenError::Io)?.is_file() {
        return Err(OpenError::NotRegular);
    }
    let mut bytes = Vec::new();
    file.take(MARKER_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(OpenError::Io)?;
    if bytes.len() as u64 > MARKER_LIMIT {
        return Err(OpenError::NotRegular);
    }
    Ok(bytes)
}

fn installed_on_disk(directory: &Path, path: &Path, manifest: &Manifest) -> bool {
    let Ok(marker) = read_marker(directory) else {
        return false;
    };
    let Ok(marker) = serde_json::from_slice::<Marker>(&marker) else {
        return false;
    };
    marker.id == manifest.id
        && marker.sha256 == manifest.sha256
        && marker.bytes == manifest.bytes
        && regular_file_len(path, manifest.bytes)
}

/// Whether `path` is a regular file of exactly `expected` bytes, checked on
/// the opened descriptor so a swapped-in symlink or FIFO cannot pass.
fn regular_file_len(path: &Path, expected: u64) -> bool {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()
        .and_then(|file| file.metadata().ok())
        .is_some_and(|metadata| metadata.is_file() && metadata.len() == expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    impl Installer {
        async fn install(&self) -> InstallResult {
            if self.installed() {
                return Ok(());
            }
            let operation = self.begin().ok_or(InstallError::Closed)?;
            Self::follow(operation.done.subscribe()).await
        }

        async fn follow(mut done: watch::Receiver<Option<InstallResult>>) -> InstallResult {
            loop {
                if let Some(result) = done.borrow().clone() {
                    return result;
                }
                if done.changed().await.is_err() {
                    return Err(InstallError::Aborted);
                }
            }
        }
    }

    fn manifest(url: String, body: &[u8]) -> Manifest {
        Manifest {
            id: "test-model".to_owned(),
            file_name: "model.gguf".to_owned(),
            url,
            bytes: body.len() as u64,
            sha256: format!("{:x}", Sha256::digest(body)),
        }
    }

    async fn server(
        body: Vec<u8>,
        declared: Option<usize>,
        split: Option<(usize, Duration)>,
        hits: Arc<AtomicUsize>,
    ) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("address");
        let task = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            hits.fetch_add(1, Ordering::SeqCst);
            let mut request = vec![0u8; 4096];
            let _ = stream.read(&mut request).await;
            let length = match declared {
                Some(0) => String::new(),
                Some(declared) => format!("Content-Length: {declared}\r\n"),
                None => format!("Content-Length: {}\r\n", body.len()),
            };
            let header = format!("HTTP/1.1 200 OK\r\n{length}Connection: close\r\n\r\n");
            let _ = stream.write_all(header.as_bytes()).await;
            if let Some((at, delay)) = split {
                let (first, rest) = body.split_at(at.min(body.len()));
                let _ = stream.write_all(first).await;
                tokio::time::sleep(delay).await;
                let _ = stream.write_all(rest).await;
            } else {
                let _ = stream.write_all(&body).await;
            }
            let _ = stream.shutdown().await;
        });
        (format!("http://{address}/model.gguf"), task)
    }

    /// Accepts the request and never answers it, so the client waits for
    /// headers until it is cancelled.
    async fn stalled_server(hits: Arc<AtomicUsize>) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("address");
        let task = tokio::spawn(async move {
            let Ok((_stream, _)) = listener.accept().await else {
                return;
            };
            hits.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<()>().await;
        });
        (format!("http://{address}/model.gguf"), task)
    }

    /// Serves one body per request, in order.
    async fn sequence_server(
        bodies: Vec<Vec<u8>>,
        hits: Arc<AtomicUsize>,
    ) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("address");
        let task = tokio::spawn(async move {
            for body in bodies {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                hits.fetch_add(1, Ordering::SeqCst);
                let mut request = vec![0u8; 4096];
                let _ = stream.read(&mut request).await;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.shutdown().await;
            }
        });
        (format!("http://{address}/model.gguf"), task)
    }

    /// Serves a stalled first request after a partial write, then serves the
    /// full body to the next request.
    async fn stalled_then_full_server(
        body: Vec<u8>,
        hits: Arc<AtomicUsize>,
    ) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("address");
        let task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                hits.fetch_add(1, Ordering::SeqCst);
                let mut request = vec![0u8; 4096];
                let _ = stream.read(&mut request).await;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let (first, _) = body.split_at(16.min(body.len()));
                let _ = stream.write_all(first).await;
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            if let Ok((mut stream, _)) = listener.accept().await {
                hits.fetch_add(1, Ordering::SeqCst);
                let mut request = vec![0u8; 4096];
                let _ = stream.read(&mut request).await;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.shutdown().await;
            }
        });
        (format!("http://{address}/model.gguf"), task)
    }

    fn installer(directory: &Path, manifest: Manifest) -> Installer {
        Installer::with_manifest(directory.to_owned(), manifest)
    }

    fn operation() -> Arc<Operation> {
        let (cancel, _) = watch::channel(false);
        let (done, _) = watch::channel::<Option<InstallResult>>(None);
        Arc::new(Operation { cancel, done })
    }

    /// The HTTP client needs the application it belongs to, as the server
    /// runs it. Tests build a bare application rather than serving one.
    fn application() -> laravel::Application {
        laravel::Application::configure().create()
    }

    async fn install(installer: &Installer) -> InstallResult {
        application()
            .scope(async || installer.install().await)
            .await
    }

    async fn wait_hits(hits: &Arc<AtomicUsize>, expected: usize) {
        for _ in 0..400 {
            if hits.load(Ordering::SeqCst) >= expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the fixture server was not reached");
    }

    fn no_partials(directory: &Path) -> bool {
        std::fs::read_dir(directory)
            .expect("directory")
            .filter_map(Result::ok)
            .all(|entry| !entry.file_name().to_string_lossy().ends_with(".partial"))
    }

    async fn wait_for_partial(directory: &Path) {
        for _ in 0..400 {
            if !no_partials(directory) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the partial file was not created");
    }

    fn marker_temps(directory: &Path) -> Vec<String> {
        std::fs::read_dir(directory)
            .expect("directory")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&format!(".{MARKER}.")) && name.ends_with(".tmp"))
            .collect()
    }

    async fn wait_state(installer: &Installer, expected: InstallState) {
        for _ in 0..400 {
            if installer.state() == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("state {:?} never became {expected:?}", installer.state());
    }

    #[tokio::test]
    async fn removing_a_marked_sparse_model_clears_its_directory() {
        let directory = tempfile::tempdir().expect("directory");
        let body = vec![0u8; 4096];
        let manifest = manifest("http://127.0.0.1/model.gguf".to_owned(), &body);
        let model = directory.path().join(&manifest.file_name);
        let file = std::fs::File::create(&model).expect("model");
        file.set_len(body.len() as u64).expect("sparse model");
        std::fs::write(
            directory.path().join(MARKER),
            serde_json::to_vec(&Marker {
                id: manifest.id.clone(),
                sha256: manifest.sha256.clone(),
                bytes: manifest.bytes,
                installed_at: None,
            })
            .expect("marker"),
        )
        .expect("marker file");
        let installer = installer(directory.path(), manifest);
        assert!(installer.installed());
        assert_eq!(installer.state(), InstallState::Installed);

        installer.remove().await.expect("remove");
        assert!(!installer.installed());
        assert_eq!(installer.state(), InstallState::Absent);
        assert!(!directory.path().exists());
    }

    #[tokio::test]
    async fn removing_cancels_a_live_install_and_deletes_its_directory() {
        let directory = tempfile::tempdir().expect("directory");
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = stalled_server(hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, b"pinned-model-bytes"));
        application()
            .scope(async || {
                assert!(installer.start());
                wait_hits(&hits, 1).await;
                installer.remove().await.expect("remove");
            })
            .await;
        task.abort();
        assert!(!installer.installed());
        assert_eq!(installer.state(), InstallState::Absent);
        assert!(!directory.path().exists());
    }

    #[tokio::test]
    async fn downloads_verifies_and_publishes() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"pinned-model-bytes".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = server(body.clone(), None, None, hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &body));
        install(&installer).await.expect("install");
        task.await.expect("server");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(installer.state(), InstallState::Installed);
        assert_eq!(std::fs::read(installer.path()).expect("model"), body);
        let marker: Value =
            serde_json::from_slice(&std::fs::read(directory.path().join(MARKER)).expect("marker"))
                .expect("marker JSON");
        assert_eq!(marker["id"], "test-model");
        assert_eq!(marker["bytes"], body.len());
        assert!(installer.installed());
    }

    #[tokio::test]
    async fn adopts_a_valid_existing_file_without_network() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"already-here".to_vec();
        std::fs::write(directory.path().join("model.gguf"), &body).expect("model");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), &body),
        );
        install(&installer).await.expect("adopt");
        assert_eq!(installer.state(), InstallState::Installed);
        assert!(directory.path().join(MARKER).is_file());
    }

    #[tokio::test]
    async fn ignores_an_oversized_marker_and_adopts_the_model() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"model-with-a-bad-marker".to_vec();
        std::fs::write(directory.path().join("model.gguf"), &body).expect("model");
        std::fs::write(directory.path().join(MARKER), vec![b'x'; 9000]).expect("marker");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), &body),
        );
        assert!(!installer.installed());
        install(&installer).await.expect("adopt");
        assert!(installer.installed());
        let marker = std::fs::read(directory.path().join(MARKER)).expect("marker");
        assert!(marker.len() as u64 <= MARKER_LIMIT);
    }

    #[tokio::test]
    async fn refuses_a_short_download_and_leaves_no_install() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"too-short".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = server(body.clone(), Some(0), None, hits).await;
        let mut expected = manifest(url, b"a-longer-expected-body");
        expected.bytes = 20;
        let installer = installer(directory.path(), expected);
        let error = install(&installer).await.expect_err("short");
        task.await.expect("server");
        assert!(matches!(error, InstallError::Short { .. }), "{error}");
        assert!(matches!(installer.state(), InstallState::Error { .. }));
        assert!(!installer.path().exists());
        assert!(!directory.path().join(MARKER).exists());
        assert!(
            std::fs::read_dir(directory.path())
                .expect("directory")
                .all(|entry| !entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".partial"))
        );
    }

    #[tokio::test]
    async fn refuses_a_bad_digest_and_leaves_no_install() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"same-size-wrong-hash".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = server(body.clone(), None, None, hits).await;
        let mut expected = manifest(url, &body);
        expected.sha256 = "0".repeat(64);
        let installer = installer(directory.path(), expected);
        let error = install(&installer).await.expect_err("digest");
        task.await.expect("server");
        assert!(matches!(error, InstallError::Digest), "{error}");
        assert!(!installer.path().exists());
        assert!(!directory.path().join(MARKER).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refuses_a_symlink_or_fifo_at_the_model_leaf() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"leaf-model".to_vec();
        let manifest = manifest("http://127.0.0.1:9/model.gguf".to_owned(), &body);
        let path = directory.path().join("model.gguf");

        let name = CString::new(path.as_os_str().as_bytes()).expect("path");
        // SAFETY: `name` is a valid NUL-terminated path and `0o600` is a mode.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let first = installer(directory.path(), manifest.clone());
        let error = install(&first).await.expect_err("fifo");
        assert!(matches!(error, InstallError::NotRegular), "{error}");

        std::fs::write(directory.path().join("real.gguf"), &body).expect("real");
        std::fs::remove_file(&path).expect("fifo");
        std::os::unix::fs::symlink(directory.path().join("real.gguf"), &path).expect("symlink");
        let second = installer(directory.path(), manifest);
        let error = install(&second).await.expect_err("symlink");
        assert!(matches!(error, InstallError::NotRegular), "{error}");
        assert!(
            std::fs::symlink_metadata(&path)
                .expect("leaf")
                .file_type()
                .is_symlink()
        );
    }

    #[tokio::test]
    async fn cancels_safely_and_removes_the_partial_file() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"a-download-that-keeps-writing".repeat(64);
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = server(
            body.clone(),
            None,
            Some((16, Duration::from_millis(500))),
            hits.clone(),
        )
        .await;
        let installer = installer(directory.path(), manifest(url, &body));
        let app = application();
        let install = app.scope(async || installer.install().await);
        let cancel = async {
            // Cancel while the server holds the stream open after its first
            // chunk, so the installer is genuinely mid-download.
            wait_hits(&hits, 1).await;
            installer.cancel();
        };
        let (result, ()) = tokio::join!(install, cancel);
        task.await.expect("server");
        assert!(matches!(result, Err(InstallError::Cancelled)), "{result:?}");
        assert_eq!(installer.state(), InstallState::Absent);
        assert!(!installer.path().exists());
        assert!(!directory.path().join(MARKER).exists());
        assert!(
            std::fs::read_dir(directory.path())
                .expect("directory")
                .all(|entry| !entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".partial"))
        );
    }

    #[tokio::test]
    async fn cancels_while_waiting_for_headers() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"headers-never-arrive".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = stalled_server(hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &body));
        let app = application();
        let install = app.scope(async || installer.install().await);
        let cancel = async {
            wait_hits(&hits, 1).await;
            installer.cancel();
        };
        let (result, ()) = tokio::join!(install, cancel);
        task.abort();
        assert!(matches!(result, Err(InstallError::Cancelled)), "{result:?}");
        assert_eq!(installer.state(), InstallState::Absent);
        assert!(!installer.path().exists());
        assert!(!directory.path().join(MARKER).exists());
    }

    #[tokio::test]
    async fn cancels_during_adoption_and_keeps_the_existing_file() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"existing-model-bytes".to_vec();
        std::fs::write(directory.path().join("model.gguf"), &body).expect("model");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), &body),
        );
        let operation = operation();
        let mut cancelled = operation.cancel.subscribe();
        let adoption = installer.inner.adopt_existing(&mut cancelled);
        tokio::pin!(adoption);
        let result = std::future::poll_fn(|context| {
            let poll = adoption.as_mut().poll(context);
            if poll.is_pending() && installer.state() == InstallState::Verifying {
                operation.cancel.send_replace(true);
            }
            poll
        })
        .await;
        assert!(matches!(result, Err(InstallError::Cancelled)), "{result:?}");
        assert_eq!(
            std::fs::read(directory.path().join("model.gguf")).expect("model"),
            body
        );
        assert!(!directory.path().join(MARKER).exists());
    }

    #[tokio::test]
    async fn concurrent_installs_share_one_download() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"one-download".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = server(body.clone(), None, None, hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &body));
        let app = application();
        let (first, second) = app
            .scope(async || tokio::join!(installer.install(), installer.install()))
            .await;
        task.await.expect("server");
        first.expect("first");
        second.expect("second");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(installer.state(), InstallState::Installed);
    }

    #[tokio::test]
    async fn duplicate_failures_share_one_result_and_one_request() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"same-size-wrong-hash".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = server(body.clone(), None, None, hits.clone()).await;
        let mut expected = manifest(url, &body);
        expected.sha256 = "0".repeat(64);
        let installer = installer(directory.path(), expected);
        let app = application();
        let (first, second) = app
            .scope(async || tokio::join!(installer.install(), installer.install()))
            .await;
        task.await.expect("server");
        assert!(matches!(first, Err(InstallError::Digest)), "{first:?}");
        assert!(matches!(second, Err(InstallError::Digest)), "{second:?}");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(matches!(installer.state(), InstallState::Error { .. }));
    }

    #[tokio::test]
    async fn duplicate_cancellations_share_one_result() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"both-wait-for-headers".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = stalled_server(hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &body));
        let app = application();
        let installs = app.scope(async || tokio::join!(installer.install(), installer.install()));
        let cancel = async {
            wait_hits(&hits, 1).await;
            installer.cancel();
        };
        let ((first, second), ()) = tokio::join!(installs, cancel);
        task.abort();
        assert!(matches!(first, Err(InstallError::Cancelled)), "{first:?}");
        assert!(matches!(second, Err(InstallError::Cancelled)), "{second:?}");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(installer.state(), InstallState::Absent);
    }

    #[tokio::test]
    async fn a_later_request_retries_after_a_failure() {
        let directory = tempfile::tempdir().expect("directory");
        let good = b"retry-good-model".to_vec();
        let bad = b"retry-bad--model".to_vec();
        assert_eq!(good.len(), bad.len());
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = sequence_server(vec![bad, good.clone()], hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &good));
        let first = install(&installer).await.expect_err("first");
        assert!(matches!(first, InstallError::Digest), "{first}");
        assert!(matches!(installer.state(), InstallState::Error { .. }));
        install(&installer).await.expect("retry");
        task.await.expect("server");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(installer.state(), InstallState::Installed);
        assert_eq!(std::fs::read(installer.path()).expect("model"), good);
    }

    #[tokio::test]
    async fn a_dropped_partial_guard_removes_the_file_and_settles() {
        let directory = tempfile::tempdir().expect("directory");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), b"body"),
        );
        let path = directory.path().join(".model.partial");
        std::fs::write(&path, b"partial").expect("partial");
        drop(PartialFile {
            path: path.clone(),
            inner: Arc::clone(&installer.inner),
            armed: true,
        });
        assert!(!path.exists());
        assert_eq!(installer.state(), InstallState::Absent);
    }

    #[tokio::test]
    async fn a_dropped_caller_leaves_the_worker_until_cancel_settles_it() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"caller-goes-away".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = stalled_server(hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &body));
        let app = application();
        {
            let mut install = Box::pin(app.scope(async || installer.install().await));
            tokio::select! {
                result = &mut install => panic!("the install returned early: {result:?}"),
                () = wait_hits(&hits, 1) => {}
            }
        }
        wait_state(
            &installer,
            InstallState::Downloading {
                received_bytes: 0,
                total_bytes: body.len() as u64,
            },
        )
        .await;
        installer.cancel();
        wait_state(&installer, InstallState::Absent).await;
        task.abort();
        assert!(!installer.path().exists());
        assert!(!directory.path().join(MARKER).exists());
    }
    #[tokio::test(flavor = "current_thread")]
    async fn a_cancel_before_the_worker_polls_is_observed() {
        let directory = tempfile::tempdir().expect("directory");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), b"never-fetched"),
        );
        let result = application()
            .scope(async || {
                // The worker is spawned but cannot run until this task
                // yields, so the cancel lands with no receiver yet.
                let operation = installer.begin().expect("operation");
                installer.cancel();
                tokio::time::timeout(
                    Duration::from_secs(2),
                    Installer::follow(operation.done.subscribe()),
                )
                .await
                .expect("the stored cancel is observed")
            })
            .await;
        assert!(matches!(result, Err(InstallError::Cancelled)), "{result:?}");
        assert_eq!(installer.state(), InstallState::Absent);
        assert!(!installer.path().exists());
        assert!(!directory.path().join(MARKER).exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_late_caller_sees_the_finished_result() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"already-installed".to_vec();
        std::fs::write(directory.path().join("model.gguf"), &body).expect("model");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), &body),
        );
        application()
            .scope(async || {
                let operation = installer.begin().expect("operation");
                wait_state(&installer, InstallState::Installed).await;
                // The worker has finished and left its result in the watch;
                // subscribing now must still receive it.
                tokio::time::timeout(
                    Duration::from_secs(2),
                    Installer::follow(operation.done.subscribe()),
                )
                .await
                .expect("the stored result is observed")
                .expect("adopted");
            })
            .await;
        assert!(installer.installed());
    }

    #[tokio::test]
    async fn a_failed_marker_rename_cleans_the_temp_and_keeps_the_model() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"verified-despite-marker".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = server(body.clone(), None, None, hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &body));
        // A directory at the marker path makes the final rename fail after
        // the model itself has been verified and published.
        std::fs::create_dir(directory.path().join(MARKER)).expect("marker directory");
        let error = install(&installer).await.expect_err("marker rename");
        task.await.expect("server");
        assert!(
            matches!(installer.state(), InstallState::Error { .. }),
            "{error}"
        );
        assert_eq!(std::fs::read(installer.path()).expect("model"), body);
        assert!(
            marker_temps(directory.path()).is_empty(),
            "a failed rename must remove its temp"
        );
        std::fs::remove_dir(directory.path().join(MARKER)).expect("marker directory");
        install(&installer).await.expect("adoption retry");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "the retry adopts the verified model without another download"
        );
        assert!(installer.installed());
    }
    #[test]
    fn an_abort_guard_releases_only_its_own_slot() {
        let directory = tempfile::tempdir().expect("directory");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), b"body"),
        );
        let first = operation();
        let second = operation();
        installer.inner.operation.lock().expect("slot").operation = Some(Arc::clone(&second));
        drop(OperationGuard {
            inner: Arc::clone(&installer.inner),
            operation: Arc::clone(&first),
            armed: true,
        });
        assert!(
            installer
                .inner
                .operation
                .lock()
                .expect("slot")
                .operation
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &second))
        );
        let receiver = first.done.subscribe();
        let result = receiver.borrow().as_ref().cloned();
        assert!(
            matches!(result, Some(Err(InstallError::Aborted))),
            "{result:?}"
        );
    }

    #[test]
    fn a_never_polled_worker_releases_the_slot_and_reports_aborted() {
        let directory = tempfile::tempdir().expect("directory");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), b"never-fetched"),
        );
        let app = application();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let operation = runtime
            .block_on(app.scope(async || installer.begin()))
            .expect("operation");
        // The worker was spawned but never polled; dropping the runtime drops
        // the future and its operation guard.
        drop(runtime);
        assert!(
            installer
                .inner
                .operation
                .lock()
                .expect("slot")
                .operation
                .is_none()
        );
        assert_eq!(installer.state(), InstallState::Absent);
        assert!(!installer.path().exists());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let result = runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                Installer::follow(operation.done.subscribe()),
            )
            .await
        });
        let result = result.expect("the abort is stored for a late follower");
        assert!(matches!(result, Err(InstallError::Aborted)), "{result:?}");
        // No implicit retry: the abort released the slot, so a new explicit
        // request starts its own attempt.
        let retry = runtime.block_on(app.scope(async || {
            tokio::time::timeout(Duration::from_secs(2), installer.install()).await
        }));
        assert!(matches!(retry, Ok(Err(InstallError::Http(_)))), "{retry:?}");
    }

    #[tokio::test]
    async fn an_aborted_download_after_a_partial_write_settles_and_allows_a_retry() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"aborted-after-a-partial-write".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = stalled_then_full_server(body.clone(), hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &body));
        let app = application();
        let operation = operation();
        let handle = app
            .scope(async || {
                installer.inner.operation.lock().expect("slot").operation =
                    Some(Arc::clone(&operation));
                let guard = OperationGuard {
                    inner: Arc::clone(&installer.inner),
                    operation: Arc::clone(&operation),
                    armed: true,
                };
                let inner = Arc::clone(&installer.inner);
                let worker = Arc::clone(&operation);
                Some(laravel::task::spawn(async move {
                    inner.run(worker, guard).await;
                }))
            })
            .await
            .expect("worker");
        wait_for_partial(directory.path()).await;
        handle.abort();
        let _ = handle.await;
        assert!(!installer.path().exists());
        assert!(no_partials(directory.path()));
        assert!(!directory.path().join(MARKER).exists());
        assert!(marker_temps(directory.path()).is_empty());
        assert_eq!(installer.state(), InstallState::Absent);
        assert!(
            installer
                .inner
                .operation
                .lock()
                .expect("slot")
                .operation
                .is_none()
        );
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            Installer::follow(operation.done.subscribe()),
        )
        .await
        .expect("the abort is stored for a late follower");
        assert!(matches!(result, Err(InstallError::Aborted)), "{result:?}");
        tokio::time::timeout(
            Duration::from_secs(5),
            app.scope(async || installer.install().await),
        )
        .await
        .expect("the retry starts")
        .expect("the retry installs");
        task.await.expect("server");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(std::fs::read(installer.path()).expect("model"), body);
        assert!(installer.installed());
    }
    #[tokio::test(flavor = "current_thread")]
    async fn a_retry_cannot_start_before_the_aborted_state_is_settled() {
        use std::sync::mpsc;

        let directory = tempfile::tempdir().expect("directory");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), b"body"),
        );
        let app = application();
        app.scope(async || {
            let aborted = operation();
            installer.inner.operation.lock().expect("slot").operation = Some(Arc::clone(&aborted));
            *installer.inner.current.lock().expect("state") = InstallState::Downloading {
                received_bytes: 1,
                total_bytes: 2,
            };
            let (reached, reached_rx) = mpsc::channel();
            let (release, release_rx) = mpsc::channel();
            let release_rx = Mutex::new(release_rx);
            *installer.inner.probe.lock().expect("probe") = Some(Arc::new(move || {
                let _ = reached.send(());
                let _ = release_rx.lock().expect("release").recv();
            }));
            let inner = Arc::clone(&installer.inner);
            let operation = Arc::clone(&aborted);
            let abort = std::thread::spawn(move || inner.abort(&operation));
            reached_rx.recv().expect("the abort reached its probe");
            // The slot must still name the aborting operation, so a request
            // arriving during the probe joins it instead of creating a retry
            // that the old ordering could overwrite after releasing the slot.
            let shared = installer.begin().expect("joined");
            assert!(
                Arc::ptr_eq(&shared, &aborted),
                "a retry must not start before the aborted state settles"
            );
            let _ = release.send(());
            abort.join().expect("abort");
            assert!(
                installer
                    .inner
                    .operation
                    .lock()
                    .expect("slot")
                    .operation
                    .is_none()
            );
            assert_eq!(installer.state(), InstallState::Absent);
            let receiver = aborted.done.subscribe();
            assert!(
                matches!(
                    receiver.borrow().as_ref().cloned(),
                    Some(Err(InstallError::Aborted))
                ),
                "the abort is stored"
            );
            *installer.inner.probe.lock().expect("probe") = None;
            // With the slot settled, a new explicit request starts its own
            // operation rather than reusing the abort.
            let retry = installer.begin().expect("retry");
            assert!(!Arc::ptr_eq(&retry, &aborted));
            retry.cancel.send_replace(true);
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                Installer::follow(retry.done.subscribe()),
            )
            .await
            .expect("the retry settles");
            assert!(matches!(result, Err(InstallError::Cancelled)), "{result:?}");
        })
        .await;
    }
    #[tokio::test(flavor = "current_thread")]
    async fn a_closed_installer_refuses_a_start_before_any_worker() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"never-fetched".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = stalled_server(hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &body));
        // Hold the instance as a resolved service would, then close it.
        installer.close();
        // A caller delayed past the close still holds this instance.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!installer.start());
        assert_eq!(hits.load(Ordering::SeqCst), 0, "no request may start");
        assert_eq!(installer.state(), InstallState::Absent);
        assert!(
            installer
                .inner
                .operation
                .lock()
                .expect("slot")
                .operation
                .is_none()
        );
        assert!(!installer.path().exists());
        let error = install(&installer).await.expect_err("closed install");
        assert!(matches!(error, InstallError::Closed), "{error}");
        task.abort();
    }

    #[tokio::test]
    async fn close_cancels_and_settles_a_running_install() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"a-download-that-keeps-writing".repeat(64);
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = server(
            body.clone(),
            None,
            Some((16, Duration::from_millis(500))),
            hits.clone(),
        )
        .await;
        let installer = installer(directory.path(), manifest(url, &body));
        let app = application();
        let install = app.scope(async || installer.install().await);
        tokio::pin!(install);
        tokio::select! {
            result = &mut install => panic!("the install returned early: {result:?}"),
            () = wait_hits(&hits, 1) => {}
        }
        installer.close();
        let settled = tokio::time::timeout(Duration::from_secs(2), installer.settled());
        let (result, settled) = tokio::join!(&mut install, settled);
        settled.expect("the install settles before the deadline");
        task.await.expect("server");
        assert!(matches!(result, Err(InstallError::Cancelled)), "{result:?}");
        assert_eq!(installer.state(), InstallState::Absent);
    }
    #[tokio::test(flavor = "current_thread")]
    async fn start_reports_downloading_before_the_worker_polls() {
        let directory = tempfile::tempdir().expect("directory");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), b"never-fetched"),
        );
        application()
            .scope(async || {
                installer.start();
                assert!(
                    matches!(
                        installer.state(),
                        InstallState::Downloading {
                            received_bytes: 0,
                            total_bytes: 13
                        }
                    ),
                    "{:?}",
                    installer.state()
                );
                installer.cancel();
                tokio::time::timeout(Duration::from_secs(2), installer.settled())
                    .await
                    .expect("the cancelled install settles");
                assert_eq!(installer.state(), InstallState::Absent);
            })
            .await;
    }
    #[tokio::test]
    async fn install_status_changes_announce_once_without_progress_spam() {
        let directory = tempfile::tempdir().expect("directory");
        let installer = installer(
            directory.path(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), b"body"),
        );
        let app = application();
        app.scope(async || {
            let events = laravel::event::fake();
            const TOPIC: usize = 1;
            installer.inner.set(InstallState::Downloading {
                received_bytes: 0,
                total_bytes: 2,
            });
            tokio::time::timeout(Duration::from_secs(2), async {
                while events.dispatched::<crate::events::DataChanged>().len() < TOPIC {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the install announced");
            installer.inner.set(InstallState::Downloading {
                received_bytes: 1,
                total_bytes: 2,
            });
            tokio::time::sleep(Duration::from_millis(50)).await;
            events.assert_dispatched_times::<crate::events::DataChanged>(TOPIC);

            installer.inner.set(InstallState::Verifying);
            tokio::time::timeout(Duration::from_secs(2), async {
                while events.dispatched::<crate::events::DataChanged>().len() < TOPIC + 1 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("verifying announced");
            events.assert_dispatched_times::<crate::events::DataChanged>(TOPIC + 1);
        })
        .await;
    }
}
