//! The pinned embedding model's local installer: stream the one GGUF, check
//! its size and SHA-256, then publish it beside a marker.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use patterm_history::semantic::{
    MODEL_BYTES, MODEL_FILE, MODEL_ID, MODEL_SHA256, MODEL_URL, model_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::watch;

use crate::outbound_http::OutboundHttp;

const MARKER: &str = "installed.json";
const MARKER_LIMIT: u64 = 4096;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);
const READ_CHUNK: usize = 64 * 1024;

pub(crate) type InstallResult = Result<(), InstallError>;
pub(crate) type OnChange = Arc<dyn Fn() + Send + Sync>;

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

struct ActiveOperation {
    cancel: watch::Sender<bool>,
    done: watch::Sender<Option<InstallResult>>,
}

#[derive(Default)]
struct Slot {
    operation: Option<Arc<ActiveOperation>>,
    closed: bool,
    removing: bool,
}

struct Inner {
    directory: PathBuf,
    path: PathBuf,
    manifest: Manifest,
    current: Mutex<InstallState>,
    slot: Mutex<Slot>,
    on_change: OnceLock<OnChange>,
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
                slot: Mutex::new(Slot::default()),
                on_change: OnceLock::new(),
            }),
        }
    }

    pub(crate) fn on_change(&self, notify: OnChange) {
        let _ = self.inner.on_change.set(notify);
    }

    pub fn state(&self) -> InstallState {
        lock(&self.inner.current).clone()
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

    pub fn start(&self, http: &OutboundHttp) -> bool {
        if self.installed() {
            return false;
        }
        self.begin(http).is_some()
    }

    pub async fn settled(&self) {
        let done = lock(&self.inner.slot)
            .operation
            .as_ref()
            .map(|op| op.done.subscribe());
        if let Some(done) = done {
            let _ = wait_done(done).await;
        }
    }

    pub(crate) fn close(&self) {
        let mut slot = lock(&self.inner.slot);
        slot.closed = true;
        if let Some(op) = slot.operation.as_ref() {
            op.cancel.send_replace(true);
        }
    }

    pub(crate) async fn remove(&self) -> InstallResult {
        let operation = {
            let mut slot = lock(&self.inner.slot);
            if slot.closed {
                return Err(InstallError::Closed);
            }
            if slot.removing {
                return Err(InstallError::Removing);
            }
            slot.removing = true;
            slot.operation.clone()
        };
        if let Some(op) = operation {
            op.cancel.send_replace(true);
            let _ = wait_done(op.done.subscribe()).await;
        }
        let result = self.inner.remove_directory().await;
        lock(&self.inner.slot).removing = false;
        self.inner.set(if result.is_ok() || !self.installed() {
            InstallState::Absent
        } else {
            InstallState::Installed
        });
        result
    }

    pub fn cancel(&self) {
        if let Some(op) = lock(&self.inner.slot).operation.as_ref() {
            op.cancel.send_replace(true);
        }
    }

    fn begin(&self, http: &OutboundHttp) -> Option<Arc<ActiveOperation>> {
        let mut slot = lock(&self.inner.slot);
        if slot.closed || slot.removing {
            return None;
        }
        if let Some(op) = slot.operation.as_ref() {
            return Some(Arc::clone(op));
        }
        let (cancel, _) = watch::channel(false);
        let (done, _) = watch::channel::<Option<InstallResult>>(None);
        let op = Arc::new(ActiveOperation { cancel, done });
        slot.operation = Some(Arc::clone(&op));
        drop(slot);
        // Report initial progress before the spawned task polls so immediate
        // status reads see `"downloading"`.
        self.inner.set(InstallState::Downloading {
            received_bytes: 0,
            total_bytes: self.inner.manifest.bytes,
        });
        let inner = Arc::clone(&self.inner);
        let worker = Arc::clone(&op);
        let http = http.clone();
        drop(tokio::spawn(async move {
            inner.run(http, worker).await;
        }));
        Some(op)
    }
}

impl Inner {
    async fn run(self: Arc<Self>, http: OutboundHttp, op: Arc<ActiveOperation>) {
        let mut cancelled = op.cancel.subscribe();
        let result = self.perform(&http, &mut cancelled).await;
        let state = match &result {
            Ok(()) => InstallState::Installed,
            Err(InstallError::Cancelled) => InstallState::Absent,
            Err(error) => InstallState::Error {
                error: error.to_string(),
            },
        };
        self.set(state);
        let mut slot = lock(&self.slot);
        if slot
            .operation
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &op))
        {
            slot.operation.take();
        }
        drop(slot);
        op.done.send_replace(Some(result));
    }

    async fn perform(
        self: &Arc<Self>,
        http: &OutboundHttp,
        cancelled: &mut watch::Receiver<bool>,
    ) -> InstallResult {
        if installed_on_disk(&self.directory, &self.path, &self.manifest) {
            return Ok(());
        }
        if *cancelled.borrow() {
            return Err(InstallError::Cancelled);
        }
        self.private_directory().await?;
        if *cancelled.borrow() {
            return Err(InstallError::Cancelled);
        }
        if self.adopt_existing(cancelled).await? {
            return Ok(());
        }
        self.download(http, cancelled).await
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

    async fn adopt_existing(
        self: &Arc<Self>,
        cancelled: &mut watch::Receiver<bool>,
    ) -> Result<bool, InstallError> {
        let mut file = match tokio::fs::File::open(&self.path).await {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let meta = file.metadata().await?;
        if !meta.is_file() || meta.len() != self.manifest.bytes {
            return Ok(false);
        }
        if *cancelled.borrow() {
            return Err(InstallError::Cancelled);
        }
        self.set(InstallState::Verifying);
        let mut buffer = vec![0u8; READ_CHUNK];
        let mut hash = Sha256::new();
        let mut received = 0u64;
        loop {
            if *cancelled.borrow() {
                return Err(InstallError::Cancelled);
            }
            let read = tokio::select! {
                signal = cancelled.changed() => {
                    if signal.is_err() || *cancelled.borrow() {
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
        if *cancelled.borrow() {
            return Err(InstallError::Cancelled);
        }
        self.write_marker(received).await?;
        Ok(true)
    }

    async fn download(
        self: &Arc<Self>,
        http: &OutboundHttp,
        cancelled: &mut watch::Receiver<bool>,
    ) -> InstallResult {
        let _ = tokio::fs::remove_file(self.directory.join(MARKER)).await;
        let partial = self.directory.join(format!(
            ".{}.{}.partial",
            self.manifest.file_name,
            uuid::Uuid::new_v4()
        ));
        let result = self.fetch(http, &partial, cancelled).await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        result
    }

    async fn fetch(
        self: &Arc<Self>,
        http: &OutboundHttp,
        partial: &Path,
        cancelled: &mut watch::Receiver<bool>,
    ) -> InstallResult {
        let response = tokio::select! {
            _ = wait_cancelled(cancelled) => return Err(InstallError::Cancelled),
            response = http.get(&self.manifest.url).stream() => {
                response.map_err(|error| InstallError::Http(error.to_string()))?
            }
        };
        if !response.successful() {
            return Err(InstallError::Status(response.status().as_u16()));
        }
        if let Some(declared) = response
            .header("content-length")
            .and_then(|length| length.parse::<u64>().ok())
            .filter(|length| *length > 0)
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
            if *cancelled.borrow() {
                return Err(InstallError::Cancelled);
            }
            let chunk = tokio::select! {
                signal = cancelled.changed() => {
                    if signal.is_err() || *cancelled.borrow() {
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
        if *cancelled.borrow() {
            return Err(InstallError::Cancelled);
        }
        let _ = tokio::fs::remove_file(&self.path).await;
        tokio::fs::rename(partial, &self.path).await?;
        self.write_marker(received).await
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
        let write = async {
            let mut options = tokio::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                options.mode(0o600);
            }
            let mut file = options.open(&temporary).await?;
            file.write_all(&content).await?;
            file.sync_all().await?;
            drop(file);
            tokio::fs::rename(&temporary, self.directory.join(MARKER)).await?;
            Ok::<_, InstallError>(())
        }
        .await;
        if write.is_err() {
            let _ = tokio::fs::remove_file(&temporary).await;
        }
        write
    }

    fn set(&self, state: InstallState) {
        let changed = {
            let mut current = lock(&self.current);
            let changed = std::mem::discriminant(&*current) != std::mem::discriminant(&state);
            *current = state;
            changed
        };
        if changed && let Some(notify) = self.on_change.get() {
            notify();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn wait_cancelled(cancelled: &mut watch::Receiver<bool>) {
    while !*cancelled.borrow() {
        if cancelled.changed().await.is_err() {
            return;
        }
    }
}

async fn wait_done(mut done: watch::Receiver<Option<InstallResult>>) -> Option<InstallResult> {
    loop {
        if let Some(result) = done.borrow().clone() {
            return Some(result);
        }
        if done.changed().await.is_err() {
            return None;
        }
    }
}

fn installed_on_disk(directory: &Path, path: &Path, manifest: &Manifest) -> bool {
    let marker_path = directory.join(MARKER);
    let Ok(marker_meta) = std::fs::metadata(&marker_path) else {
        return false;
    };
    if !marker_meta.is_file() || marker_meta.len() > MARKER_LIMIT {
        return false;
    }
    let Ok(marker_bytes) = std::fs::read(&marker_path) else {
        return false;
    };
    let Ok(marker) = serde_json::from_slice::<Marker>(&marker_bytes) else {
        return false;
    };
    let Ok(model_meta) = std::fs::metadata(path) else {
        return false;
    };
    marker.id == manifest.id
        && marker.sha256 == manifest.sha256
        && marker.bytes == manifest.bytes
        && model_meta.is_file()
        && model_meta.len() == manifest.bytes
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    impl Installer {
        async fn install(&self, http: &OutboundHttp) -> InstallResult {
            if self.installed() {
                return Ok(());
            }
            let op = self.begin(http).ok_or(InstallError::Closed)?;
            wait_done(op.done.subscribe())
                .await
                .unwrap_or(Err(InstallError::Cancelled))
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

    async fn serve(
        body: Vec<u8>,
        status: &str,
        declared: Option<usize>,
        split: Option<(usize, Duration)>,
        hits: Arc<AtomicUsize>,
    ) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let status = status.to_owned();
        let task = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            hits.fetch_add(1, Ordering::SeqCst);
            let mut req = [0u8; 4096];
            let _ = stream.read(&mut req).await;
            let cl = match declared {
                Some(0) => String::new(),
                Some(n) => format!("Content-Length: {n}\r\n"),
                None => format!("Content-Length: {}\r\n", body.len()),
            };
            let hdr = format!("HTTP/1.1 {status}\r\n{cl}Connection: close\r\n\r\n");
            let _ = stream.write_all(hdr.as_bytes()).await;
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

    async fn stalled_server(hits: Arc<AtomicUsize>) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let Ok((_stream, _)) = listener.accept().await else {
                return;
            };
            hits.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<()>().await;
        });
        (format!("http://{address}/model.gguf"), task)
    }

    async fn wait_hits(hits: &Arc<AtomicUsize>, expected: usize) {
        for _ in 0..400 {
            if hits.load(Ordering::SeqCst) >= expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("fixture server was not reached");
    }

    fn has_temp_files(dir: &Path) -> bool {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| {
                let name = e.file_name();
                let s = name.to_string_lossy();
                s.ends_with(".partial") || s.ends_with(".tmp")
            })
    }

    #[tokio::test]
    async fn downloads_verifies_and_publishes() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"pinned-model-bytes".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = serve(body.clone(), "200 OK", None, None, hits.clone()).await;
        let installer = Installer::with_manifest(dir.path().to_owned(), manifest(url, &body));
        installer.install(&OutboundHttp::default()).await.unwrap();
        task.await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(installer.state(), InstallState::Installed);
        assert!(installer.installed());
        assert_eq!(std::fs::read(installer.path()).unwrap(), body);
        assert!(!has_temp_files(dir.path()));
    }

    #[tokio::test]
    async fn concurrent_starts_share_one_download() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"one-download".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = serve(body.clone(), "200 OK", None, None, hits.clone()).await;
        let installer = Installer::with_manifest(dir.path().to_owned(), manifest(url, &body));
        let http = OutboundHttp::default();
        let (a, b) = tokio::join!(installer.install(&http), installer.install(&http));
        task.await.unwrap();
        a.unwrap();
        b.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn adopts_existing_verified_file_without_network() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"already-here".to_vec();
        std::fs::write(dir.path().join("model.gguf"), &body).unwrap();
        let installer = Installer::with_manifest(
            dir.path().to_owned(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), &body),
        );
        installer.install(&OutboundHttp::default()).await.unwrap();
        assert_eq!(installer.state(), InstallState::Installed);
        assert!(installer.installed());
    }

    #[tokio::test]
    async fn refuses_mismatched_digest_oversized_body_and_bad_status() {
        let http = OutboundHttp::default();

        // Bad SHA-256
        let dir = tempfile::tempdir().unwrap();
        let body = b"same-size-wrong-hash".to_vec();
        let (url, task) = serve(
            body.clone(),
            "200 OK",
            None,
            None,
            Arc::new(AtomicUsize::new(0)),
        )
        .await;
        let mut bad_sha = manifest(url, &body);
        bad_sha.sha256 = "0".repeat(64);
        let installer = Installer::with_manifest(dir.path().to_owned(), bad_sha);
        let err = installer.install(&http).await.unwrap_err();
        task.await.unwrap();
        assert!(matches!(err, InstallError::Digest));
        assert!(matches!(installer.state(), InstallState::Error { .. }));
        assert!(!installer.path().exists() && !has_temp_files(dir.path()));

        // Oversized streaming body (chunked / un-declared wrong len)
        let dir = tempfile::tempdir().unwrap();
        let body = b"much-larger-than-expected".to_vec();
        let (url, task) = serve(
            body.clone(),
            "200 OK",
            Some(0),
            None,
            Arc::new(AtomicUsize::new(0)),
        )
        .await;
        let mut small = manifest(url, b"small");
        small.bytes = 5;
        let installer = Installer::with_manifest(dir.path().to_owned(), small);
        let err = installer.install(&http).await.unwrap_err();
        let _ = task.await;
        assert!(matches!(err, InstallError::TooLarge));
        assert!(matches!(installer.state(), InstallState::Error { .. }));
        assert!(!has_temp_files(dir.path()));

        // Bad HTTP status + no double on_change (Downloading -> Error directly, no Absent hop)
        let dir = tempfile::tempdir().unwrap();
        let (url, task) = serve(
            b"nope".to_vec(),
            "404 Not Found",
            None,
            None,
            Arc::new(AtomicUsize::new(0)),
        )
        .await;
        let installer = Installer::with_manifest(dir.path().to_owned(), manifest(url, b"expected"));
        let transitions = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&transitions);
        let inst_state = Arc::clone(&installer.inner);
        installer.on_change(Arc::new(move || {
            seen.lock()
                .unwrap()
                .push(std::mem::discriminant(&*lock(&inst_state.current)));
        }));
        let err = installer.install(&http).await.unwrap_err();
        task.await.unwrap();
        assert!(matches!(err, InstallError::Status(404)));
        let transitions = transitions.lock().unwrap();
        assert_eq!(transitions.len(), 2, "expected Downloading -> Error only");
        assert_eq!(
            transitions[1],
            std::mem::discriminant(&InstallState::Error {
                error: String::new()
            })
        );
    }

    #[tokio::test]
    async fn cancels_during_download_and_removes_partial() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"a-download-that-keeps-writing".repeat(64);
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = serve(
            body.clone(),
            "200 OK",
            None,
            Some((16, Duration::from_millis(400))),
            hits.clone(),
        )
        .await;
        let installer = Installer::with_manifest(dir.path().to_owned(), manifest(url, &body));
        let http = OutboundHttp::default();
        let install = installer.install(&http);
        let cancel = async {
            wait_hits(&hits, 1).await;
            installer.cancel();
        };
        let (res, ()) = tokio::join!(install, cancel);
        task.await.unwrap();
        assert!(matches!(res, Err(InstallError::Cancelled)));
        assert_eq!(installer.state(), InstallState::Absent);
        assert!(!installer.path().exists());
        assert!(!has_temp_files(dir.path()));
    }

    #[tokio::test]
    async fn cancels_during_adoption_and_keeps_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let body = vec![0x5Au8; 2 * 1024 * 1024];
        std::fs::write(dir.path().join("model.gguf"), &body).unwrap();
        let installer = Installer::with_manifest(
            dir.path().to_owned(),
            manifest("http://127.0.0.1:9/model.gguf".to_owned(), &body),
        );
        let inner = Arc::clone(&installer.inner);
        installer.on_change(Arc::new(move || {
            if matches!(*lock(&inner.current), InstallState::Verifying)
                && let Some(op) = lock(&inner.slot).operation.as_ref()
            {
                op.cancel.send_replace(true);
            }
        }));
        let err = installer
            .install(&OutboundHttp::default())
            .await
            .unwrap_err();
        assert!(matches!(err, InstallError::Cancelled));
        assert_eq!(installer.state(), InstallState::Absent);
        assert_eq!(std::fs::read(dir.path().join("model.gguf")).unwrap(), body);
        assert!(!dir.path().join(MARKER).exists());
    }

    #[tokio::test]
    async fn close_rejects_late_start_and_remove_resets_state() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"model-bytes".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = stalled_server(hits.clone()).await;
        let installer = Installer::with_manifest(dir.path().to_owned(), manifest(url, &body));
        installer.close();
        assert!(!installer.start(&OutboundHttp::default()));
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        task.abort();

        let dir = tempfile::tempdir().unwrap();
        let (url, task) = serve(
            body.clone(),
            "200 OK",
            None,
            None,
            Arc::new(AtomicUsize::new(0)),
        )
        .await;
        let installer = Installer::with_manifest(dir.path().to_owned(), manifest(url, &body));
        installer.install(&OutboundHttp::default()).await.unwrap();
        task.await.unwrap();
        installer.remove().await.unwrap();
        assert!(!installer.installed());
        assert_eq!(installer.state(), InstallState::Absent);
        assert!(!dir.path().exists());
    }
}
