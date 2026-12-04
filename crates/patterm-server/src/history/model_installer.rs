//! The pinned embedding model's local installer: stream the one GGUF, check
//! its size and SHA-256, then publish it beside a marker. The setting, routes
//! and the index loop are wired separately; this file only owns the file.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use laravel::http::client;
use patterm_history::semantic::{
    MODEL_BYTES, MODEL_FILE, MODEL_ID, MODEL_SHA256, MODEL_URL, model_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::watch;

const MARKER: &str = "installed.json";
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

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
pub struct Manifest {
    pub id: String,
    pub file_name: String,
    pub url: String,
    pub bytes: u64,
    pub sha256: String,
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

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("the model download was cancelled")]
    Cancelled,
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
    Io(#[from] std::io::Error),
    #[error("the model marker could not be written: {0}")]
    Marker(String),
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

pub struct Installer {
    directory: PathBuf,
    path: PathBuf,
    manifest: Manifest,
    current: Mutex<InstallState>,
    /// Concurrent install requests share one download.
    running: tokio::sync::Mutex<()>,
    cancel: Mutex<Option<watch::Sender<bool>>>,
}

impl Installer {
    pub fn new(data_dir: &Path) -> Self {
        let path = model_path(data_dir);
        let directory = path
            .parent()
            .map_or_else(|| data_dir.to_path_buf(), Path::to_path_buf);
        Self::with_manifest(directory, Manifest::pinned())
    }

    pub fn with_manifest(directory: PathBuf, manifest: Manifest) -> Self {
        let path = directory.join(&manifest.file_name);
        let current = if installed_on_disk(&directory, &path, &manifest) {
            InstallState::Installed
        } else {
            InstallState::Absent
        };
        Self {
            directory,
            path,
            manifest,
            current: Mutex::new(current),
            running: tokio::sync::Mutex::new(()),
            cancel: Mutex::new(None),
        }
    }

    pub fn state(&self) -> InstallState {
        self.current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn installed(&self) -> bool {
        installed_on_disk(&self.directory, &self.path, &self.manifest)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Downloads unless a valid install is present or one is already running.
    /// `changed` runs as the state moves, including progress.
    pub async fn install(&self, changed: &(dyn Fn() + Send + Sync)) -> Result<(), InstallError> {
        if self.installed() {
            return Ok(());
        }
        let _running = self.running.lock().await;
        if self.installed() {
            return Ok(());
        }
        self.private_directory().await?;
        if self.adopt_existing().await? {
            self.set(InstallState::Installed, changed);
            return Ok(());
        }
        let (cancel, cancelled) = watch::channel(false);
        *self
            .cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cancel);
        let result = self.download(cancelled, changed).await;
        *self
            .cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        match result {
            Ok(()) => {
                self.set(InstallState::Installed, changed);
                Ok(())
            }
            Err(InstallError::Cancelled) => {
                self.set(InstallState::Absent, changed);
                Err(InstallError::Cancelled)
            }
            Err(error) => {
                self.set(
                    InstallState::Error {
                        error: error.to_string(),
                    },
                    changed,
                );
                Err(error)
            }
        }
    }

    /// Stops a running install; it removes its partial file and reports Absent.
    pub fn cancel(&self) {
        let cancel = self
            .cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cancel) = cancel.as_ref() {
            let _ = cancel.send(true);
        }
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
    /// wrote before its marker, is adopted without downloading it again.
    async fn adopt_existing(&self) -> Result<bool, InstallError> {
        let Ok(metadata) = tokio::fs::metadata(&self.path).await else {
            return Ok(false);
        };
        if !metadata.is_file() || metadata.len() != self.manifest.bytes {
            return Ok(false);
        }
        let mut file = tokio::fs::File::open(&self.path).await?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            use tokio::io::AsyncReadExt as _;
            let read = file.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
        }
        if format!("{:x}", hash.finalize()) != self.manifest.sha256 {
            return Ok(false);
        }
        self.write_marker(metadata.len()).await?;
        Ok(true)
    }

    async fn download(
        &self,
        mut cancelled: watch::Receiver<bool>,
        changed: &(dyn Fn() + Send + Sync),
    ) -> Result<(), InstallError> {
        let _ = tokio::fs::remove_file(self.directory.join(MARKER)).await;
        let partial = self.directory.join(format!(
            ".{}.{}.partial",
            self.manifest.file_name,
            uuid::Uuid::new_v4()
        ));
        let result = self.fetch(&partial, &mut cancelled, changed).await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        result
    }

    async fn fetch(
        &self,
        partial: &Path,
        cancelled: &mut watch::Receiver<bool>,
        changed: &(dyn Fn() + Send + Sync),
    ) -> Result<(), InstallError> {
        let response = client::get(&self.manifest.url)
            .stream()
            .await
            .map_err(|error| InstallError::Http(error.to_string()))?;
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
        self.set(
            InstallState::Downloading {
                received_bytes: 0,
                total_bytes: self.manifest.bytes,
            },
            changed,
        );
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
                self.set(
                    InstallState::Downloading {
                        received_bytes: received,
                        total_bytes: self.manifest.bytes,
                    },
                    changed,
                );
            }
        }
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        self.set(InstallState::Verifying, changed);
        if received != self.manifest.bytes {
            return Err(InstallError::Short {
                received,
                expected: self.manifest.bytes,
            });
        }
        if format!("{:x}", hash.finalize()) != self.manifest.sha256 {
            return Err(InstallError::Digest);
        }
        let _ = tokio::fs::remove_file(&self.path).await;
        tokio::fs::rename(partial, &self.path).await?;
        self.write_marker(received).await?;
        Ok(())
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
        let mut file = options.open(&temporary).await?;
        file.write_all(&content).await?;
        file.sync_all().await?;
        drop(file);
        tokio::fs::rename(&temporary, self.directory.join(MARKER)).await?;
        Ok(())
    }

    fn set(&self, state: InstallState, changed: &(dyn Fn() + Send + Sync)) {
        *self
            .current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
        changed();
    }
}

fn installed_on_disk(directory: &Path, path: &Path, manifest: &Manifest) -> bool {
    let Ok(marker) = std::fs::read(directory.join(MARKER)) else {
        return false;
    };
    let Ok(marker) = serde_json::from_slice::<Marker>(&marker) else {
        return false;
    };
    marker.id == manifest.id
        && marker.sha256 == manifest.sha256
        && marker.bytes == manifest.bytes
        && std::fs::metadata(path)
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == manifest.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncReadExt as _;
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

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

    fn installer(directory: &Path, manifest: Manifest) -> Installer {
        Installer::with_manifest(directory.to_owned(), manifest)
    }

    /// The HTTP client needs the application it belongs to, as the server
    /// runs it. Tests build a bare application rather than serving one.
    fn application() -> laravel::Application {
        laravel::Application::configure().create()
    }

    #[tokio::test]
    async fn downloads_verifies_and_publishes() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"pinned-model-bytes".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = server(body.clone(), None, None, hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &body));
        application()
            .scope(async || installer.install(&|| {}).await)
            .await
            .expect("install");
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
        application()
            .scope(async || installer.install(&|| {}).await)
            .await
            .expect("adopt");
        assert_eq!(installer.state(), InstallState::Installed);
        assert!(directory.path().join(MARKER).is_file());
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
        let error = application()
            .scope(async || installer.install(&|| {}).await)
            .await
            .expect_err("short");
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
        let error = application()
            .scope(async || installer.install(&|| {}).await)
            .await
            .expect_err("digest");
        task.await.expect("server");
        assert!(matches!(error, InstallError::Digest), "{error}");
        assert!(!installer.path().exists());
        assert!(!directory.path().join(MARKER).exists());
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
        let install = app.scope(async || installer.install(&|| {}).await);
        let cancel = async {
            // Cancel while the server holds the stream open after its first
            // chunk, so the installer is genuinely mid-download.
            while hits.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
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
    async fn concurrent_installs_share_one_download() {
        let directory = tempfile::tempdir().expect("directory");
        let body = b"one-download".to_vec();
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, task) = server(body.clone(), None, None, hits.clone()).await;
        let installer = installer(directory.path(), manifest(url, &body));
        let app = application();
        let (first, second) = app
            .scope(async || tokio::join!(installer.install(&|| {}), installer.install(&|| {})))
            .await;
        task.await.expect("server");
        first.expect("first");
        second.expect("second");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(installer.state(), InstallState::Installed);
    }
}
