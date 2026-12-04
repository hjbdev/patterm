//! Local images a figure shows, copied into the transcript image store
//! (`<data>/transcript-images`), where the client reads them by hash.
//!
//! The layout is the TypeScript `TranscriptImageStore`'s: `<sha256>.<ext>`,
//! 0600 files in a 0700 directory, kept seven days and 256 MiB. The
//! Integrated hosts store transcript images in the same directory (M4).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;

pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_STORED_BYTES: u64 = 256 * 1024 * 1024;
const RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
// Pruning walks the directory, so it runs on the first store and then
// every so often.
const PRUNE_EVERY: u64 = 50;

#[derive(Debug)]
pub struct FigureImages {
    directory: PathBuf,
    stored: AtomicU64,
}

impl FigureImages {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            directory: data_dir.join("transcript-images"),
            stored: AtomicU64::new(0),
        }
    }

    /// Stores the image at `file`, a resolved path, returning its hash, or
    /// `None` when it isn't a PNG, JPEG, GIF or WebP under 10 MiB.
    pub async fn from_file(&self, file: &Path) -> Option<String> {
        let metadata = tokio::fs::metadata(file).await.ok()?;
        if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES {
            return None;
        }
        let bytes = tokio::fs::read(file).await.ok()?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_IMAGE_BYTES {
            return None;
        }
        let extension = image_extension(&bytes)?;
        let sha256 = super::hex(&Sha256::digest(&bytes));
        self.store(&sha256, extension, &bytes).await.ok()?;
        Some(sha256)
    }

    async fn store(&self, sha256: &str, extension: &str, bytes: &[u8]) -> std::io::Result<()> {
        tokio::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)
            .await?;
        let filename = self.directory.join(format!("{sha256}.{extension}"));
        // A repeat keeps the existing copy fresh for retention.
        if super::touch(&filename).await.is_err() {
            let temporary = self
                .directory
                .join(format!(".{}.part", laravel::str::uuid()));
            let written = async {
                let mut file = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&temporary)
                    .await?;
                file.write_all(bytes).await?;
                file.flush().await?;
                tokio::fs::rename(&temporary, &filename).await
            }
            .await;
            if written.is_err() {
                let _ = tokio::fs::remove_file(&temporary).await;
            }
            written?;
        }
        if self
            .stored
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(PRUNE_EVERY)
        {
            prune(&self.directory).await;
        }
        Ok(())
    }
}

const TYPES: [(&str, &str); 4] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
];

impl FigureImages {
    /// The stored image with this hash and its content type, while it's
    /// still kept. Its bytes are hashed again, so a replaced file is never
    /// served as something else.
    pub async fn read(&self, sha256: &str) -> Option<(Vec<u8>, &'static str)> {
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        for (extension, mime) in TYPES {
            let filename = self.directory.join(format!("{sha256}.{extension}"));
            let Ok(metadata) = tokio::fs::symlink_metadata(&filename).await else {
                continue;
            };
            if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES {
                return None;
            }
            let bytes = tokio::fs::read(&filename).await.ok()?;
            let intact = image_extension(&bytes) == Some(extension)
                && super::hex(&Sha256::digest(&bytes)) == sha256;
            return intact.then_some((bytes, mime));
        }
        None
    }
}

/// The stored extension for an image's content type.
fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Removes images past their week, then the oldest past the budget.
async fn prune(directory: &Path) {
    let Ok(mut entries) = tokio::fs::read_dir(directory).await else {
        return;
    };
    let now = SystemTime::now();
    let mut kept = Vec::new();
    let mut total = 0;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let Ok(metadata) = entry.metadata().await else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(now);
        if now.duration_since(modified).unwrap_or_default() > RETENTION {
            let _ = tokio::fs::remove_file(entry.path()).await;
        } else {
            total += metadata.len();
            kept.push((modified, metadata.len(), entry.path()));
        }
    }
    kept.sort();
    for (_, size, path) in kept {
        if total <= MAX_STORED_BYTES {
            break;
        }
        let _ = tokio::fs::remove_file(path).await;
        total -= size;
    }
}
