//! Reading the images Integrated transcripts show, by hash.
//!
//! The harness hosts store them (`patterm_harness::projection::ImageStore`:
//! content-addressed, 0600 files in a 0700 directory, pruned after seven
//! days or past 256 MiB) in `<data>/transcript-images`, which the server
//! names when it starts a session. Rows carry only the hash, so images are
//! served by hash, never by a server path. Figures store their local
//! images here too (`figures::images`), and the client reads both kinds
//! through `GET /api/transcript-images/{sha256}`.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use patterm_protocol::harnesses::TranscriptImage;
use sha2::{Digest as _, Sha256};

/// The largest image the store keeps.
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

const EXTENSIONS: [(&str, &str); 4] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
];

/// The store's directory under the data directory.
pub fn directory(data_dir: &Path) -> PathBuf {
    data_dir.join("transcript-images")
}

pub fn is_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The stored image with this hash, if it's still kept. Its bytes are
/// sniffed and hashed again, so a replaced file is never served as
/// something else.
pub async fn read(directory: &Path, sha256: &str) -> Option<TranscriptImage> {
    if !is_hash(sha256) {
        return None;
    }
    for (mime, extension) in EXTENSIONS {
        let filename = directory.join(format!("{sha256}.{extension}"));
        let Ok(metadata) = tokio::fs::symlink_metadata(&filename).await else {
            continue;
        };
        if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES {
            return None;
        }
        let bytes = tokio::fs::read(&filename).await.ok()?;
        let intact =
            image_mime(&bytes) == Some(mime) && hex::encode(Sha256::digest(&bytes)) == sha256;
        return intact.then(|| TranscriptImage {
            mime: mime.to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        });
    }
    None
}

/// A Markdown image belongs to the agent's checkout. Verify the opened
/// descriptor too, so swapping a directory for a symlink cannot escape it.
pub async fn worktree_image(root: &Path, path: &str) -> Option<TranscriptImage> {
    use std::os::fd::AsRawFd as _;
    use tokio::io::AsyncReadExt as _;

    if path.is_empty() || path.len() > 4096 || root.parent().is_none() {
        return None;
    }
    let file = root.join(path);
    let relative = file.strip_prefix(root).ok()?;
    if relative
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return None;
    }
    let file = tokio::fs::canonicalize(file).await.ok()?;
    if !file.starts_with(root) {
        return None;
    }
    let handle = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&file)
        .await
        .ok()?;
    let opened = tokio::fs::read_link(format!("/proc/self/fd/{}", handle.as_raw_fd()))
        .await
        .ok()?;
    let meta = handle.metadata().await.ok()?;
    if opened != file || !meta.is_file() || meta.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    handle
        .take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return None;
    }
    Some(TranscriptImage {
        mime: image_mime(&bytes)?.to_owned(),
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

/// The image type its first bytes say, as uploads are sniffed.
fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}
