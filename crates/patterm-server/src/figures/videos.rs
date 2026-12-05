//! Temporary, content-addressed copies of the local videos agents show in
//! figures, in `<data>/figure-videos` as `<sha256>.mp4` or `.webm`.
//!
//! Videos are far larger than images, so they have their own directory and
//! budget, are copied and hashed as streams rather than read whole, and are
//! served as bytes over `/api/figure-video/{sha256}` rather than as base64.

use std::collections::{HashMap, VecDeque};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use sha2::{Digest as _, Sha256};
use tokio::fs::File;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};

pub const MAX_VIDEO_BYTES: u64 = 100 * 1024 * 1024;
const MAX_STORED_BYTES: u64 = 1024 * 1024 * 1024;
const RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A partial copy older than this was abandoned by a crash.
const ABANDONED: Duration = Duration::from_secs(24 * 60 * 60);
const HEADER_BYTES: usize = 64;
const CACHED_FILES: usize = 200;
const CHUNK: usize = 1024 * 1024;
/// HEIF and AVIF stills share MP4's container.
const STILL_BRANDS: [&[u8; 4]; 10] = [
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1", b"avif", b"avis",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredVideo {
    pub sha256: String,
    pub mime: &'static str,
    pub size: u64,
}

#[derive(Debug)]
pub struct FigureVideos {
    directory: PathBuf,
    /// Copies of unchanged files by their real path and identity, newest
    /// last, so a page rendered again isn't copied again.
    files: Mutex<(HashMap<String, StoredVideo>, VecDeque<String>)>,
    /// Publishing, renewing and pruning hold the store, so a copy renewed or
    /// published meanwhile is never removed on a stale reading.
    exclusive: tokio::sync::Mutex<()>,
}

/// The container a file's first bytes declare: MP4 (ISO base media) or
/// WebM. The codecs inside are the browser's to play or refuse.
pub fn sniff(header: &[u8]) -> Option<&'static str> {
    if header.len() >= 12 && &header[4..8] == b"ftyp" {
        let brand = &header[8..12];
        return (!STILL_BRANDS.iter().any(|still| still.as_slice() == brand))
            .then_some("video/mp4");
    }
    if header.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        // The EBML header names its DocType near the start.
        let doctype = header.windows(2).position(|pair| pair == [0x42, 0x82])?;
        if doctype > 0 && doctype + 3 < header.len() {
            let length = usize::from(header[doctype + 2] & 0x7f);
            let start = doctype + 3;
            let name = &header[start..(start + length).min(header.len())];
            if name == b"webm" {
                return Some("video/webm");
            }
        }
    }
    None
}

fn extension(mime: &str) -> &'static str {
    if mime == "video/webm" { "webm" } else { "mp4" }
}

impl FigureVideos {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            directory: data_dir.join("figure-videos"),
            files: Mutex::default(),
            exclusive: tokio::sync::Mutex::new(()),
        }
    }

    fn filename(&self, sha256: &str, mime: &str) -> PathBuf {
        self.directory.join(format!("{sha256}.{}", extension(mime)))
    }

    /// Copies the video at `filename` into the store. `allowed` decides
    /// whether a real path may be shown; it is checked against the file
    /// actually opened, so a path swapped for a link after the caller
    /// resolved it can't bring in a file from elsewhere.
    pub async fn from_file(
        &self,
        filename: &Path,
        allowed: impl Fn(&Path) -> bool,
    ) -> Option<StoredVideo> {
        let mut source = File::open(filename).await.ok()?;
        let metadata = source.metadata().await.ok()?;
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_VIDEO_BYTES {
            return None;
        }
        let real = opened_path(&source).await?;
        if !allowed(&real) {
            return None;
        }
        let key = format!(
            "{}\0{}\0{}\0{}\0{}",
            real.display(),
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime_nsec() + metadata.mtime() * 1_000_000_000
        );
        let cached = self.cached(&key);
        if let Some(video) = cached {
            let _store = self.exclusive.lock().await;
            if touch_ok(&self.filename(&video.sha256, video.mime)).await {
                return Some(video);
            }
        }
        let mut header = Vec::with_capacity(HEADER_BYTES);
        (&mut source)
            .take(HEADER_BYTES as u64)
            .read_to_end(&mut header)
            .await
            .ok()?;
        let mime = sniff(&header)?;
        tokio::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)
            .await
            .ok()?;
        // The copy is hashed as it is written, so the stored bytes are the
        // hashed ones even if the source changes meanwhile.
        let temporary = self
            .directory
            .join(format!(".{}.part", uuid::Uuid::new_v4()));
        let copied = self.copy(&mut source, &temporary, mime).await;
        let _ = tokio::fs::remove_file(&temporary).await;
        let video = copied?;
        {
            let mut files = self
                .files
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (map, order) = &mut *files;
            if map.insert(key.clone(), video.clone()).is_none() {
                order.push_back(key);
            }
            if order.len() > CACHED_FILES
                && let Some(oldest) = order.pop_front()
            {
                map.remove(&oldest);
            }
        }
        // Each new copy keeps the store within its budget.
        let _store = self.exclusive.lock().await;
        self.sweep(SystemTime::now()).await;
        Some(video)
    }

    fn cached(&self, key: &str) -> Option<StoredVideo> {
        self.files
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0
            .get(key)
            .cloned()
    }

    /// Streams `source` from its start into `temporary`, then publishes it
    /// under its hash unless that copy exists, which is renewed instead.
    async fn copy(
        &self,
        source: &mut File,
        temporary: &Path,
        mime: &'static str,
    ) -> Option<StoredVideo> {
        source.seek(std::io::SeekFrom::Start(0)).await.ok()?;
        let mut target = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(temporary)
            .await
            .ok()?;
        let mut hash = Sha256::new();
        let mut size = 0u64;
        let mut buffer = vec![0; CHUNK];
        loop {
            let read = source.read(&mut buffer).await.ok()?;
            if read == 0 {
                break;
            }
            size += read as u64;
            if size > MAX_VIDEO_BYTES {
                return None;
            }
            hash.update(&buffer[..read]);
            target.write_all(&buffer[..read]).await.ok()?;
        }
        target.flush().await.ok()?;
        drop(target);
        let video = StoredVideo {
            sha256: super::hex(&hash.finalize()),
            mime,
            size,
        };
        let _store = self.exclusive.lock().await;
        let published = self.filename(&video.sha256, mime);
        if !touch_ok(&published).await {
            tokio::fs::rename(temporary, &published).await.ok()?;
        }
        Some(video)
    }

    /// The stored video with this hash, opened, checked again so a
    /// replaced file isn't served as something else. An expired copy is
    /// gone even before the next prune removes it.
    pub async fn locate(&self, sha256: &str) -> Option<(File, &'static str, u64)> {
        if !super::is_sha256(sha256) {
            return None;
        }
        for mime in ["video/mp4", "video/webm"] {
            let Ok(mut file) = File::open(self.filename(sha256, mime)).await else {
                continue;
            };
            let metadata = file.metadata().await.ok()?;
            let mut header = Vec::with_capacity(HEADER_BYTES);
            (&mut file)
                .take(HEADER_BYTES as u64)
                .read_to_end(&mut header)
                .await
                .ok()?;
            let age = metadata
                .modified()
                .ok()
                .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                .unwrap_or_default();
            if age > RETENTION {
                return None;
            }
            let ok = metadata.is_file()
                && metadata.len() <= MAX_VIDEO_BYTES
                && sniff(&header) == Some(mime);
            if !ok {
                return None;
            }
            file.seek(std::io::SeekFrom::Start(0)).await.ok()?;
            return Some((file, mime, metadata.len()));
        }
        None
    }

    /// Removes copies that expired while the server was stopped, as TS did
    /// at start.
    pub async fn prune(&self) {
        let _store = self.exclusive.lock().await;
        self.sweep(SystemTime::now()).await;
    }

    /// Removes expired copies, then the oldest past the budget. The caller
    /// holds `exclusive`.
    async fn sweep(&self, now: SystemTime) {
        let Ok(mut entries) = tokio::fs::read_dir(&self.directory).await else {
            return;
        };
        let mut kept = Vec::new();
        let mut total = 0;
        while let Ok(Some(entry)) = entries.next_entry().await {
            let Ok(metadata) = tokio::fs::metadata(entry.path()).await else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let path = entry.path();
            let partial = path
                .extension()
                .is_some_and(|extension| extension == "part");
            let modified = metadata.modified().unwrap_or(now);
            let limit = if partial { ABANDONED } else { RETENTION };
            if now.duration_since(modified).unwrap_or_default() > limit {
                let _ = tokio::fs::remove_file(&path).await;
            } else {
                total += metadata.len();
                kept.push((modified, metadata.len(), path, partial));
            }
        }
        kept.sort();
        for (_, size, path, partial) in kept {
            if total <= MAX_STORED_BYTES {
                break;
            }
            if partial {
                continue;
            }
            let _ = tokio::fs::remove_file(path).await;
            total -= size;
        }
    }
}

/// Renews a stored copy for retention, or says it is gone.
async fn touch_ok(filename: &Path) -> bool {
    super::touch(filename).await.is_ok()
}

/// The real path of the file a descriptor holds. Linux names it in /proc,
/// so nothing done to the path after opening can change the answer.
async fn opened_path(file: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd as _;
    let real = tokio::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .await
        .ok()?;
    let deleted = real.to_string_lossy().ends_with(" (deleted)");
    (real.is_absolute() && !deleted).then_some(real)
}
