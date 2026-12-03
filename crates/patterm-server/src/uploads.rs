//! The upload store: files attached to prompts, kept a week in the data
//! directory's `uploads`, at most 10 MiB each and 256 MiB or 1,000 files
//! in all. Integrated agents read them back with their prompts (M4).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

pub const MAX_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
const MAX_STORED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_STORED_FILES: usize = 1_000;
const RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Debug)]
pub struct Uploads {
    directory: PathBuf,
    /// Saves run one at a time, so two can't both fit under the limits.
    saving: Mutex<()>,
}

#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error("Files must be at most 10 MiB")]
    TooLarge,
    #[error("Upload storage is full. Remove unused files from the server uploads directory.")]
    Full,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl Uploads {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            directory: data_dir.join("uploads"),
            saving: Mutex::new(()),
        }
    }

    /// Stores `body` under a fresh name ending in a safe form of `name`,
    /// first dropping uploads past their week, and returns its path.
    pub async fn save(&self, name: &str, body: &[u8]) -> Result<PathBuf, UploadError> {
        if body.len() > MAX_UPLOAD_BYTES {
            return Err(UploadError::TooLarge);
        }
        let _saving = self.saving.lock().await;
        tokio::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)
            .await?;
        let (mut total, mut count) = (0, 0);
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
        if total + body.len() as u64 > MAX_STORED_BYTES || count >= MAX_STORED_FILES {
            return Err(UploadError::Full);
        }
        let filename = self
            .directory
            .join(format!("{}-{}", laravel::str::uuid(), safe_name(name)));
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
}

/// The name's last component, with anything but `[A-Za-z0-9._-]` as `_`,
/// cut to 100 characters.
fn safe_name(name: &str) -> String {
    // As `path.basename`: trailing separators don't count.
    let base = name.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let safe: String = base
        .encode_utf16()
        .take(100)
        .map(|unit| match char::from_u32(u32::from(unit)) {
            Some(character) if character.is_ascii_alphanumeric() || "._-".contains(character) => {
                character
            }
            _ => '_',
        })
        .collect();
    if safe.is_empty() {
        "attachment".to_owned()
    } else {
        safe
    }
}
