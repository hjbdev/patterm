//! The upload store: files attached to prompts, kept a week in the data
//! directory's `uploads`, at most 10 MiB each and 256 MiB or 1,000 files
//! in all. Integrated agents read them back with their prompts:
//! [`Uploads::describe`] checks one before it goes to an agent.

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
            .join(format!("{}-{}", uuid::Uuid::new_v4(), safe_name(name)));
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
    #[error("Attachments must be at most 10 MiB")]
    TooLarge,
    #[error("Attachment content is not text or a supported image or PDF")]
    Unrecognised,
    #[error("Attachment content is not a supported type")]
    Unsupported,
}

impl Uploads {
    /// Checks a stored upload before an agent gets it. The store is shared
    /// by the owner's sessions, so containment and content are checked
    /// here rather than trusting a client's path or type: the real path
    /// must be inside the store, and the whole content decides the type.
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
        let bytes = tokio::fs::read(&real)
            .await
            .map_err(|_| DescribeError::NotFile)?;
        let mime = sniff_mime(&bytes).ok_or(DescribeError::Unrecognised)?;
        if !is_supported_attachment_mime(mime) {
            return Err(DescribeError::Unsupported);
        }
        let name = supplied_name
            .map(|name| {
                let clean: String = name
                    .chars()
                    .filter(|c| !matches!(*c, '\u{0}'..='\u{1f}' | '\u{7f}'))
                    .collect();
                String::from_utf16_lossy(&clean.trim().encode_utf16().take(255).collect::<Vec<_>>())
            })
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                real.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        Ok(StoredUpload {
            path: real,
            name,
            mime,
            size: metadata.len(),
        })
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

/// Images, text and PDFs, which every harness can take.
pub fn is_supported_attachment_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "application/pdf"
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
