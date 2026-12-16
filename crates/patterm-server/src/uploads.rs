//! The upload store: files attached to prompts, kept a week in the data
//! directory's `uploads`. Images are at most 10 MiB each; every other
//! upload is at most 256 MiB, and the store holds 1 GiB or 1,000 files in
//! all. Uploads stream into bounded temporary sessions before they are
//! committed. Integrated agents read them back with their prompts:
//! [`Uploads::describe`] checks one before it goes to an agent. A Word,
//! OpenDocument or Rich Text document of at most 10 MiB goes to an agent as
//! its text, beside the original: see [`documents`]. A video, any file over
//! 10 MiB and any type no harness takes inline goes as its path.

pub mod documents;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::StreamExt as _;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
/// Files over this go to an agent as their path rather than inline.
pub const MAX_INLINE_BYTES: usize = 10 * 1024 * 1024;
/// For paired hosts' old `client.upload` method and its base64 frame.
pub const MAX_LEGACY_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
/// One chunk of a streamed paired upload; its base64 fits a peer frame.
pub const MAX_UPLOAD_CHUNK_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_UPLOAD_BYTES: usize = 256 * 1024 * 1024;
pub const UPLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
pub const UPLOAD_TOTAL_TIMEOUT: Duration = Duration::from_secs(45 * 60);
const MAX_STORED_BYTES: u64 = 1024 * 1024 * 1024;
/// Enough of the start of a file to recognise a video container.
const VIDEO_HEADER_BYTES: usize = 64;
const MAX_STORED_FILES: usize = 1_000;
/// Bounds temporary files being streamed, so uploads can't fill the disk.
const MAX_PARTIAL_SESSIONS: usize = 4;
const SESSION_IDLE: Duration = Duration::from_secs(5 * 60);
/// Outlives a local request's total deadline, so the local side's timeout
/// and abort win instead of a session expiring mid-finish.
const SESSION_TOTAL: Duration = Duration::from_secs(45 * 60 + 5 * 60);
const RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Clone)]
pub struct Uploads {
    directory: PathBuf,
    partial: PathBuf,
    /// Saves run one at a time, so two can't both fit under the limits.
    saving: Arc<Mutex<()>>,
    state: Arc<SessionState>,
}

struct SessionState {
    /// Streamed uploads not yet finished, one per slot.
    sessions: Mutex<HashMap<String, Partial>>,
    slots: Arc<Semaphore>,
    // Independent of incoming slots so simultaneous transfers in opposite
    // directions never hold the permits needed by each other's receivers.
    outbound: Semaphore,
}

struct Partial {
    file: tokio::fs::File,
    path: PathBuf,
    name: String,
    /// `None` for this host's HTTP uploads; the authenticated peer host ID
    /// for relayed uploads, so another peer cannot touch the session.
    owner: Option<String>,
    declared_size: Option<u64>,
    bytes: u64,
    header: Vec<u8>,
    started: Instant,
    active: Instant,
    /// Held until the session ends, returning its concurrency slot.
    slot: OwnedSemaphorePermit,
    wake: Arc<Notify>,
}

impl std::fmt::Debug for Uploads {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Uploads")
            .field("directory", &self.directory)
            .finish()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error("Files must be at most 256 MiB, or 10 MiB for images")]
    TooLarge,
    #[error("Upload chunk is too large")]
    ChunkTooLarge,
    #[error("Upload size did not match its declared size.")]
    SizeMismatch,
    #[error("Request body is too large")]
    BodyTooLarge,
    #[error("Upload storage is full. Remove unused files from the server uploads directory.")]
    Full,
    #[error("Too many uploads are in progress; try again.")]
    Busy,
    #[error("The upload is unknown or expired.")]
    Unknown,
    #[error("The upload timed out.")]
    TimedOut,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl UploadError {
    pub fn into_app_error(self) -> crate::error::AppError {
        use axum::http::StatusCode;
        match self {
            Self::TooLarge | Self::ChunkTooLarge | Self::BodyTooLarge => {
                crate::error::AppError::http(StatusCode::PAYLOAD_TOO_LARGE, self.to_string())
            }
            Self::SizeMismatch => {
                crate::error::AppError::http(StatusCode::BAD_REQUEST, self.to_string())
            }
            Self::Full => {
                crate::error::AppError::http(StatusCode::UNPROCESSABLE_ENTITY, self.to_string())
            }
            Self::Busy => {
                crate::error::AppError::http(StatusCode::SERVICE_UNAVAILABLE, self.to_string())
            }
            Self::Unknown => crate::error::AppError::http(StatusCode::NOT_FOUND, self.to_string()),
            Self::TimedOut => {
                crate::error::AppError::http(StatusCode::REQUEST_TIMEOUT, self.to_string())
            }
            Self::Io(error) => crate::error::AppError::internal(error),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Image,
    Video,
    Other,
}

impl Kind {
    fn limit(self) -> usize {
        match self {
            Self::Image => MAX_IMAGE_BYTES,
            Self::Video | Self::Other => MAX_UPLOAD_BYTES,
        }
    }
}

impl Uploads {
    pub fn new(data_dir: &Path) -> Self {
        let directory = data_dir.join("uploads");
        let partial = directory.join(".partial");
        // A restarted server has no live sessions: remove partial files the
        // previous process left behind (the runtime lock keeps one process).
        if let Ok(entries) = std::fs::read_dir(&partial) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        Self {
            directory,
            partial,
            saving: Arc::new(Mutex::new(())),
            state: Arc::new(SessionState {
                sessions: Mutex::new(HashMap::new()),
                slots: Arc::new(Semaphore::new(MAX_PARTIAL_SESSIONS)),
                outbound: Semaphore::new(MAX_PARTIAL_SESSIONS),
            }),
        }
    }

    /// Stores `body` under a fresh name ending in a safe form of `name`,
    /// first dropping uploads past their week, and returns its path.
    pub async fn save(&self, name: &str, body: &[u8]) -> Result<PathBuf, UploadError> {
        let video = sniff_video(body);
        let kind = classify_header(body);
        if body.len() > kind.limit() {
            return Err(UploadError::TooLarge);
        }
        let _saving = self.saving.lock().await;
        tokio::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)
            .await?;
        let (total, count) = self.count_stored().await?;
        if total + body.len() as u64 > MAX_STORED_BYTES || count >= MAX_STORED_FILES {
            return Err(UploadError::Full);
        }
        let mut stored_name = safe_name(name);
        // An agent finds a video by its path, so the path says what it is
        // even when the name doesn't.
        if let Some(extension) = video.map(video_extension)
            && !stored_name
                .to_ascii_lowercase()
                .ends_with(&format!(".{extension}"))
        {
            stored_name.push('.');
            stored_name.push_str(extension);
        }
        let filename = self
            .directory
            .join(format!("{}-{}", uuid::Uuid::new_v4(), stored_name));
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&filename)
            .await?;
        file.write_all(body).await?;
        file.flush().await?;
        Ok(filename)
    }

    /// Queue the batch here, before opening a peer RPC or reading its body.
    pub(crate) async fn outbound_slot(
        &self,
        deadline: Instant,
    ) -> Result<tokio::sync::SemaphorePermit<'_>, UploadError> {
        tokio::time::timeout_at(deadline, self.state.outbound.acquire())
            .await
            .map_err(|_| UploadError::TimedOut)?
            .map_err(|_| UploadError::Busy)
    }

    /// Streams a request body into a new upload, bounded in size and time.
    pub async fn save_stream(
        &self,
        name: &str,
        declared_size: Option<u64>,
        body: axum::body::Body,
    ) -> Result<PathBuf, UploadError> {
        let deadline = Instant::now() + UPLOAD_TOTAL_TIMEOUT;
        let id = self.begin_upload(name, declared_size).await?;
        let mut guard = AbortGuard {
            uploads: Some(self.clone()),
            id: id.clone(),
        };
        let mut stream = body.into_data_stream();
        loop {
            let now = Instant::now();
            if now >= deadline {
                self.abort_upload(&id).await;
                guard.uploads = None;
                return Err(UploadError::TimedOut);
            }
            let wait = UPLOAD_IDLE_TIMEOUT.min(deadline - now);
            let next = match tokio::time::timeout(wait, stream.next()).await {
                Err(_) => {
                    self.abort_upload(&id).await;
                    guard.uploads = None;
                    return Err(UploadError::TimedOut);
                }
                Ok(None) => break,
                Ok(Some(Ok(chunk))) => chunk,
                Ok(Some(Err(_))) => {
                    self.abort_upload(&id).await;
                    guard.uploads = None;
                    return Err(UploadError::BodyTooLarge);
                }
            };
            if let Err(error) = self.append_upload(&id, &next).await {
                self.abort_upload(&id).await;
                guard.uploads = None;
                return Err(error);
            }
        }
        let result = self.finish_upload(&id).await;
        guard.uploads = None;
        result
    }

    /// Starts a streamed upload for this host's HTTP request.
    pub async fn begin_upload(
        &self,
        name: &str,
        declared_size: Option<u64>,
    ) -> Result<String, UploadError> {
        self.begin_session(name, declared_size, None).await
    }

    /// Starts a streamed upload owned by one authenticated peer host.
    pub async fn begin_upload_for_peer(
        &self,
        name: &str,
        declared_size: Option<u64>,
        host_id: &str,
    ) -> Result<String, UploadError> {
        self.begin_session(name, declared_size, Some(host_id)).await
    }

    async fn begin_session(
        &self,
        name: &str,
        declared_size: Option<u64>,
        owner: Option<&str>,
    ) -> Result<String, UploadError> {
        if declared_size.is_some_and(|size| size > MAX_UPLOAD_BYTES as u64) {
            return Err(UploadError::TooLarge);
        }
        self.expire_sessions().await;
        // A local HTTP batch can queue for its transfer budget. Peer batches
        // queue on the sender too. If a different sender occupies this store,
        // leave time to reply before the 120 second peer request expires.
        let wait = if owner.is_some() {
            Duration::from_secs(110)
        } else {
            UPLOAD_TOTAL_TIMEOUT
        };
        let slot = tokio::time::timeout(wait, self.state.slots.clone().acquire_owned())
            .await
            .map_err(|_| UploadError::Busy)?
            .map_err(|_| UploadError::Busy)?;
        tokio::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.partial)
            .await?;
        let id = uuid::Uuid::new_v4().to_string();
        let path = self.partial.join(format!("{id}.part"));
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .await?;
        let now = Instant::now();
        self.state.sessions.lock().await.insert(
            id.clone(),
            Partial {
                file,
                path,
                name: name.to_owned(),
                owner: owner.map(str::to_owned),
                declared_size,
                bytes: 0,
                header: Vec::with_capacity(VIDEO_HEADER_BYTES),
                started: now,
                active: now,
                slot,
                wake: Arc::new(Notify::new()),
            },
        );
        self.spawn_session_expiry(&id);
        Ok(id)
    }

    /// Appends bytes to this host's streamed upload.
    pub async fn append_upload(&self, id: &str, chunk: &[u8]) -> Result<u64, UploadError> {
        self.append_owned(id, chunk, None).await
    }

    /// Appends bytes to a streamed upload owned by one peer host.
    pub async fn append_upload_for_peer(
        &self,
        id: &str,
        chunk: &[u8],
        host_id: &str,
    ) -> Result<u64, UploadError> {
        self.append_owned(id, chunk, Some(host_id)).await
    }

    async fn append_owned(
        &self,
        id: &str,
        chunk: &[u8],
        owner: Option<&str>,
    ) -> Result<u64, UploadError> {
        let mut sessions = self.state.sessions.lock().await;
        let Some(session) = sessions.get_mut(id) else {
            return Err(UploadError::Unknown);
        };
        if session.owner.as_deref() != owner {
            return Err(UploadError::Unknown);
        }
        let next_bytes = session
            .bytes
            .checked_add(chunk.len() as u64)
            .ok_or(UploadError::TooLarge)?;
        if next_bytes > MAX_UPLOAD_BYTES as u64 {
            return Err(UploadError::TooLarge);
        }
        if session
            .declared_size
            .is_some_and(|declared| next_bytes > declared)
        {
            return Err(UploadError::SizeMismatch);
        }
        let header = next_header(&session.header, chunk);
        if next_bytes > classify_header(&header).limit() as u64 {
            return Err(UploadError::TooLarge);
        }
        session.file.write_all(chunk).await?;
        session.bytes = next_bytes;
        session.header = header;
        session.active = Instant::now();
        Ok(next_bytes)
    }

    /// Commits this host's streamed upload to the store and returns its path.
    pub async fn finish_upload(&self, id: &str) -> Result<PathBuf, UploadError> {
        self.finish_owned(id, None).await
    }

    /// Commits a peer-owned streamed upload to the store.
    pub async fn finish_upload_for_peer(
        &self,
        id: &str,
        host_id: &str,
    ) -> Result<PathBuf, UploadError> {
        self.finish_owned(id, Some(host_id)).await
    }

    async fn finish_owned(
        &self,
        id: &str,
        owner: Option<&str>,
    ) -> Result<PathBuf, UploadError> {
        let session = {
            let mut sessions = self.state.sessions.lock().await;
            let allowed = sessions
                .get(id)
                .is_some_and(|session| session.owner.as_deref() == owner);
            if !allowed {
                return Err(UploadError::Unknown);
            }
            sessions.remove(id).ok_or(UploadError::Unknown)?
        };
        let Partial {
            mut file,
            path,
            name,
            declared_size,
            bytes,
            header,
            slot,
            wake,
            ..
        } = session;
        wake.notify_one();
        drop(slot);
        if let Some(declared) = declared_size
            && bytes != declared
        {
            drop(file);
            let _ = tokio::fs::remove_file(&path).await;
            return Err(UploadError::SizeMismatch);
        }
        if bytes > classify_header(&header).limit() as u64 {
            drop(file);
            let _ = tokio::fs::remove_file(&path).await;
            return Err(UploadError::TooLarge);
        }
        let result = async {
            file.flush().await?;
            drop(file);
            self.commit_partial(&path, &name, bytes, &header).await
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&path).await;
        }
        result
    }

    /// Ends this host's streamed upload without committing it.
    pub async fn abort_upload(&self, id: &str) {
        let _ = self.abort_owned(id, None).await;
    }

    /// Ends a peer-owned streamed upload without committing it.
    pub async fn abort_upload_for_peer(
        &self,
        id: &str,
        host_id: &str,
    ) -> Result<(), UploadError> {
        self.abort_owned(id, Some(host_id)).await
    }

    async fn abort_owned(&self, id: &str, owner: Option<&str>) -> Result<(), UploadError> {
        let session = {
            let mut sessions = self.state.sessions.lock().await;
            match sessions.get(id) {
                Some(session) if session.owner.as_deref() != owner => {
                    return Err(UploadError::Unknown);
                }
                Some(_) => sessions.remove(id),
                None => None,
            }
        };
        if let Some(session) = session {
            let Partial {
                file, path, wake, ..
            } = session;
            wake.notify_one();
            drop(file);
            let _ = tokio::fs::remove_file(path).await;
        }
        Ok(())
    }

    async fn commit_partial(
        &self,
        temp: &Path,
        name: &str,
        size: u64,
        header: &[u8],
    ) -> Result<PathBuf, UploadError> {
        let kind = classify_header(header);
        if size > kind.limit() as u64 {
            return Err(UploadError::TooLarge);
        }
        let _saving = self.saving.lock().await;
        tokio::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)
            .await?;
        let (total, count) = self.count_stored().await?;
        if total + size > MAX_STORED_BYTES || count >= MAX_STORED_FILES {
            return Err(UploadError::Full);
        }
        let mut stored_name = safe_name(name);
        if let Some(extension) = sniff_video(header).map(video_extension)
            && !stored_name
                .to_ascii_lowercase()
                .ends_with(&format!(".{extension}"))
        {
            stored_name.push('.');
            stored_name.push_str(extension);
        }
        let filename = self
            .directory
            .join(format!("{}-{}", uuid::Uuid::new_v4(), stored_name));
        tokio::fs::rename(temp, &filename).await?;
        Ok(filename)
    }

    /// Counts the directory's current files, dropping those past retention.
    async fn count_stored(&self) -> Result<(u64, usize), UploadError> {
        let (mut total, mut count) = (0u64, 0usize);
        let mut entries = tokio::fs::read_dir(&self.directory).await?;
        while let Some(entry) = entries.next_entry().await? {
            let metadata = entry.metadata().await?;
            if !metadata.is_file() {
                continue;
            }
            let age = metadata
                .modified()
                .ok()
                .and_then(|modified| SystemTime::now().duration_since(modified).ok());
            if age.is_some_and(|age| age > RETENTION) {
                tokio::fs::remove_file(entry.path()).await?;
            } else {
                total += metadata.len();
                count += 1;
            }
        }
        Ok((total, count))
    }

    async fn expire_sessions(&self) {
        let expired: Vec<Partial> = {
            let mut sessions = self.state.sessions.lock().await;
            let now = Instant::now();
            let ids: Vec<String> = sessions
                .iter()
                .filter(|(_, session)| stale(session, now))
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| sessions.remove(&id))
                .collect()
        };
        for session in expired {
            let Partial {
                file, path, wake, ..
            } = session;
            wake.notify_one();
            drop(file);
            let _ = tokio::fs::remove_file(path).await;
        }
    }

    fn spawn_session_expiry(&self, id: &str) {
        let state = Arc::clone(&self.state);
        let id = id.to_owned();
        tokio::spawn(async move {
            let session = loop {
                let (wait, wake) = {
                    let mut sessions = state.sessions.lock().await;
                    let Some(session) = sessions.get(&id) else {
                        return;
                    };
                    let now = Instant::now();
                    let deadline =
                        (session.active + SESSION_IDLE).min(session.started + SESSION_TOTAL);
                    if now >= deadline {
                        break sessions.remove(&id);
                    }
                    (deadline - now, Arc::clone(&session.wake))
                };
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = wake.notified() => {}
                }
            };
            if let Some(session) = session {
                let Partial { file, path, .. } = session;
                drop(file);
                let _ = tokio::fs::remove_file(path).await;
            }
        });
    }
}

fn stale(session: &Partial, now: Instant) -> bool {
    now >= (session.active + SESSION_IDLE).min(session.started + SESSION_TOTAL)
}

struct AbortGuard {
    uploads: Option<Uploads>,
    id: String,
}

impl Drop for AbortGuard {
    fn drop(&mut self) {
        if let Some(uploads) = self.uploads.take()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let id = std::mem::take(&mut self.id);
            handle.spawn(async move {
                uploads.abort_upload(&id).await;
            });
        }
    }
}

/// An upload checked for an agent: where it is, what to call it, and what
/// its content says it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredUpload {
    pub path: PathBuf,
    pub name: String,
    pub mime: &'static str,
    pub size: u64,
}

/// Why an attachment was refused, in words the owner sees.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DescribeError {
    #[error("Invalid attachment")]
    Invalid,
    #[error("Attachment storage is unavailable")]
    Unavailable,
    #[error("Attachment is not a managed upload")]
    NotManaged,
    #[error("Attachment is not a file")]
    NotFile,
    #[error("Attachments must be at most 256 MiB, or 10 MiB for images")]
    TooLarge,
    #[error(
        "Attachment content is not text, a supported image, a PDF, a document (.docx, .odt or .rtf) or an MP4, QuickTime or WebM video"
    )]
    Unrecognised,
    #[error(
        "Password-protected Word documents and older .doc files aren't supported. Save it as a Word document (.docx) without a password."
    )]
    LegacyWord,
    #[error(transparent)]
    Document(#[from] documents::DocumentError),
    #[error("Attachment content is not a supported type")]
    Unsupported,
}

impl Uploads {
    /// Checks a stored upload before an agent gets it. The store is shared
    /// by the owner's sessions, so containment and content are checked
    /// here rather than trusting a client's path or type: the real path
    /// must be inside the store, and the whole content decides the type.
    /// Large non-image files are checked from their header and go as paths.
    pub async fn describe(
        &self,
        candidate: &str,
        supplied_name: Option<&str>,
    ) -> Result<StoredUpload, DescribeError> {
        if candidate.is_empty() || candidate.contains('\0') {
            return Err(DescribeError::Invalid);
        }
        let root = tokio::fs::canonicalize(&self.directory)
            .await
            .map_err(|_| DescribeError::Unavailable)?;
        let real = tokio::fs::canonicalize(candidate)
            .await
            .map_err(|_| DescribeError::NotManaged)?;
        if !real.starts_with(&root) {
            return Err(DescribeError::NotManaged);
        }
        let metadata = tokio::fs::metadata(&real)
            .await
            .map_err(|_| DescribeError::NotFile)?;
        if !metadata.is_file() {
            return Err(DescribeError::NotFile);
        }
        if metadata.len() > MAX_UPLOAD_BYTES as u64 {
            return Err(DescribeError::TooLarge);
        }
        let name = supplied_name
            .map(|name| {
                let clean: String = name
                    .chars()
                    .filter(|c| !matches!(*c, '\u{0}'..='\u{1f}' | '\u{7f}'))
                    .collect();
                clean.trim().chars().take(255).collect::<String>()
            })
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                real.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        let header = read_header(&real).await?;
        // A video goes by its path, so only its header is read.
        if let Some(mime) = sniff_video(&header) {
            return Ok(StoredUpload {
                path: real,
                name,
                mime,
                size: metadata.len(),
            });
        }
        // Office documents are ZIP containers too. A user attaching a .zip
        // wants the original archive, even if it happens to contain Office XML.
        if documents::is_zip(&header) && name.to_ascii_lowercase().ends_with(".zip") {
            return Ok(StoredUpload {
                path: real,
                name,
                mime: "application/zip",
                size: metadata.len(),
            });
        }
        if is_image_header(&header) {
            if metadata.len() > MAX_IMAGE_BYTES as u64 {
                return Err(DescribeError::TooLarge);
            }
        } else if metadata.len() > MAX_INLINE_BYTES as u64 {
            // Large non-image files are not extracted or sent inline: only
            // bounded reads decide their type, and the agent opens the path.
            return Ok(StoredUpload {
                path: real.clone(),
                name,
                mime: large_mime(&real, &header).await?,
                size: metadata.len(),
            });
        }
        let bytes = tokio::fs::read(&real)
            .await
            .map_err(|_| DescribeError::NotFile)?;
        let bytes = if documents::is_zip(&bytes) || documents::is_rtf(&bytes) {
            let (bytes, extracted) = tokio::task::spawn_blocking(move || {
                let extracted = documents::extract(&bytes);
                (bytes, extracted)
            })
            .await
            .map_err(|_| DescribeError::Unavailable)?;
            match extracted {
                Ok((format, text)) => return self.document_text(real, name, format, &text).await,
                // Rich Text that can't be read, such as Japanese, goes as its
                // source text, as before.
                Err(_) if documents::is_rtf(&bytes) => bytes,
                // Any other archive is refused, as before.
                Err(documents::DocumentError::NotDocument) => {
                    return Err(DescribeError::Unrecognised);
                }
                Err(error) => return Err(DescribeError::Document(error)),
            }
        } else {
            bytes
        };
        if documents::is_compound_file(&bytes) && is_word_name(&name) {
            return Err(DescribeError::LegacyWord);
        }
        let mime = sniff_mime(&bytes).ok_or(DescribeError::Unrecognised)?;
        if !is_supported_attachment_mime(mime) {
            return Err(DescribeError::Unsupported);
        }
        Ok(StoredUpload {
            path: real,
            name,
            mime,
            size: metadata.len(),
        })
    }

    /// A document's text for its agent: written beside the original
    /// (`<upload>.txt`, rewritten on every send) and sent as a text file under
    /// the document's own name, so every harness reads it the way it reads
    /// text. The original stays in the store, and the text says where.
    async fn document_text(
        &self,
        original: PathBuf,
        name: String,
        format: documents::Format,
        text: &str,
    ) -> Result<StoredUpload, DescribeError> {
        let file_name = original
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or(DescribeError::Invalid)?;
        let body = format!(
            "Patterm extracted this text from the {} \"{name}\" so you can read it. The original {} is at {}.\n\
             It has the document's body with headings, list and clause numbers and tables, with tracked changes accepted. \
             Images, comments, headers, footers and footnotes are left out.\n\n---\n\n{}\n",
            format.noun(),
            format.extension(),
            original.display(),
            if text.is_empty() {
                "(The document has no text.)"
            } else {
                text
            }
        );
        let derived = original.with_file_name(format!("{file_name}.txt"));
        let temporary = original.with_file_name(format!(".{}.tmp", uuid::Uuid::new_v4()));
        let write = async {
            let mut file = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)
                .await?;
            file.write_all(body.as_bytes()).await?;
            file.flush().await?;
            // Renaming replaces whatever was there, never following a link.
            tokio::fs::rename(&temporary, &derived).await
        };
        if write.await.is_err() {
            let _ = tokio::fs::remove_file(&temporary).await;
            return Err(DescribeError::Unavailable);
        }
        Ok(StoredUpload {
            path: derived,
            name,
            mime: "text/plain",
            size: body.len() as u64,
        })
    }
}

async fn read_header(path: &Path) -> Result<Vec<u8>, DescribeError> {
    use tokio::io::AsyncReadExt as _;
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| DescribeError::NotFile)?;
    let mut header = Vec::with_capacity(VIDEO_HEADER_BYTES);
    file.take(VIDEO_HEADER_BYTES as u64)
        .read_to_end(&mut header)
        .await
        .map_err(|_| DescribeError::NotFile)?;
    Ok(header)
}

fn is_word_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".doc") || name.ends_with(".docx")
}

fn classify_header(header: &[u8]) -> Kind {
    if sniff_video(header).is_some() {
        Kind::Video
    } else if is_image_header(header) {
        Kind::Image
    } else {
        Kind::Other
    }
}

fn next_header(header: &[u8], chunk: &[u8]) -> Vec<u8> {
    if header.len() >= VIDEO_HEADER_BYTES {
        return header.to_vec();
    }
    let mut next = header.to_vec();
    let take = (VIDEO_HEADER_BYTES - next.len()).min(chunk.len());
    next.extend_from_slice(&chunk[..take]);
    next
}

fn is_image_header(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xff, 0xd8, 0xff])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

async fn large_mime(path: &Path, header: &[u8]) -> Result<&'static str, DescribeError> {
    if documents::is_zip(header) {
        Ok("application/zip")
    } else if header.starts_with(b"%PDF-") {
        Ok("application/pdf")
    } else if looks_like_utf8_text(path).await? {
        Ok("text/plain")
    } else {
        Ok("application/octet-stream")
    }
}

/// Checks a large file's whole content in bounded chunks: valid UTF-8 and
/// no NUL byte, matching [`sniff_mime`]'s text rule without buffering it.
async fn looks_like_utf8_text(path: &Path) -> Result<bool, DescribeError> {
    use tokio::io::AsyncReadExt as _;
    const CHUNK: usize = 64 * 1024;
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|_| DescribeError::NotFile)?;
    let mut window = vec![0_u8; CHUNK + 4];
    let mut carry = 0usize;
    loop {
        let read = file
            .read(&mut window[carry..])
            .await
            .map_err(|_| DescribeError::NotFile)?;
        if read == 0 {
            return Ok(carry == 0);
        }
        let total = carry + read;
        if window[..total].contains(&0) {
            return Ok(false);
        }
        match std::str::from_utf8(&window[..total]) {
            Ok(_) => carry = 0,
            Err(error) => {
                if error.error_len().is_some() {
                    return Ok(false);
                }
                let valid = error.valid_up_to();
                carry = total - valid;
                window.copy_within(valid..total, 0);
            }
        }
    }
}

/// The type the whole content says. A NUL byte anywhere or invalid UTF-8
/// rejects text, so binary isn't dropped silently by a provider, and a `.png`
/// holding SVG, HTML or a ZIP never becomes an image.
pub fn sniff_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else if let Some(video) = sniff_video(bytes) {
        Some(video)
    } else if bytes.len() >= 4
        && bytes[0] == 0x50
        && bytes[1] == 0x4b
        && matches!(bytes[2], 0x03 | 0x05 | 0x07)
    {
        // Archives and executables stay refused whatever their name.
        None
    } else if bytes.len() >= 4 && bytes[0] == 0x7f && &bytes[1..4] == b"ELF" {
        None
    } else if !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok() {
        Some("text/plain")
    } else {
        None
    }
}

/// The video container the file's header says: an ISO media file whose
/// major brand is MP4's or QuickTime's, or a Matroska file whose document
/// type is WebM. Other ISO media, such as HEIC images and M4A audio, and
/// other Matroska files are not videos here.
pub fn sniff_video(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return match &bytes[8..12] {
            b"qt  " => Some("video/quicktime"),
            b"isom" | b"iso2" | b"iso3" | b"iso4" | b"iso5" | b"iso6" | b"mp41" | b"mp42"
            | b"avc1" | b"M4V " | b"M4VH" | b"M4VP" | b"dash" | b"mmp4" | b"MSNV" => {
                Some("video/mp4")
            }
            _ => None,
        };
    }
    // The EBML header's DocType element: ID 0x4282, a one-byte size of 4,
    // then "webm".
    let header = &bytes[..bytes.len().min(VIDEO_HEADER_BYTES)];
    (header.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])
        && header
            .windows(7)
            .any(|window| window == b"\x42\x82\x84webm"))
    .then_some("video/webm")
}

fn video_extension(mime: &str) -> &'static str {
    match mime {
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        _ => "mp4",
    }
}

/// Images, text, PDFs and videos. Every harness takes the first three
/// inline; videos go as their path.
pub fn is_supported_attachment_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "application/pdf"
            | "video/mp4"
            | "video/quicktime"
            | "video/webm"
    ) || mime.starts_with("text/")
        || matches!(
            mime,
            "application/json"
                | "application/ld+json"
                | "application/toml"
                | "application/x-toml"
                | "application/yaml"
                | "application/x-yaml"
                | "application/xml"
        )
}

/// Whether a harness takes this attachment's content inline; videos and
/// types no harness takes (archives, binaries) go as paths.
pub fn is_inline_attachment_mime(mime: &str) -> bool {
    !mime.starts_with("video/") && is_supported_attachment_mime(mime)
}

/// The name's last component, with anything but `[A-Za-z0-9._-]` as `_`,
/// cut to 100 characters.
fn safe_name(name: &str) -> String {
    // As `path.basename`: trailing separators don't count.
    let base = name.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let safe: String = base
        .chars()
        .take(100)
        .map(|character| {
            if character.is_ascii_alphanumeric() || "._-".contains(character) {
                character
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() {
        "attachment".to_owned()
    } else {
        safe
    }
}
