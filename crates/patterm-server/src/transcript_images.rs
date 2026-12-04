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
        let intact = image_mime(&bytes) == Some(mime) && hex(&Sha256::digest(&bytes)) == sha256;
        return intact.then(|| TranscriptImage {
            mime: mime.to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        });
    }
    None
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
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
