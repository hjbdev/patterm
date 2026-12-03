//! Reading the images Integrated transcripts show, by hash.
//!
//! The harness hosts store them (`patterm_harness::projection::ImageStore`:
//! content-addressed, 0600 files in a 0700 directory, pruned after seven
//! days or past 256 MiB) in `<data>/transcript-images`, which the server
//! names when it starts a session. Rows carry only the hash, so images are
//! served by hash, never by a server path.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use patterm_protocol::harnesses::TranscriptImage;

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
/// checked again so a replaced file can't be served as something else.
pub async fn read(directory: &Path, sha256: &str) -> Option<TranscriptImage> {
    if !is_hash(sha256) {
        return None;
    }
    for (mime, extension) in EXTENSIONS {
        let Ok(bytes) = tokio::fs::read(directory.join(format!("{sha256}.{extension}"))).await
        else {
            continue;
        };
        return (image_mime(&bytes) == Some(mime)).then(|| TranscriptImage {
            mime: mime.to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        });
    }
    None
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
