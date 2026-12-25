//! Local images a figure shows, copied into the transcript image store
//! (`<data>/transcript-images`), where the client reads them by hash
//! through `transcript_images::read` and `GET /api/transcript-images`.
//!
//! The layout is the TypeScript `TranscriptImageStore`'s: `<sha256>.<ext>`,
//! 0600 files in a 0700 directory, kept seven days and 256 MiB. The
//! Integrated hosts store transcript images in the same directory.

use std::path::Path;

use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;

pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

/// Copies the image at `file` into `directory` as `<sha256>.<ext>`, returning
/// its hash, or `None` when it isn't a PNG, JPEG, GIF or WebP under 10 MiB.
/// Nothing is pruned here.
pub(crate) async fn store_file(directory: &Path, file: &Path) -> Option<String> {
    let metadata = tokio::fs::metadata(file).await.ok()?;
    if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let bytes = tokio::fs::read(file).await.ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_IMAGE_BYTES {
        return None;
    }
    let extension = image_extension(&bytes)?;
    let sha256 = hex::encode(Sha256::digest(&bytes));
    write(directory, &sha256, extension, &bytes).await.ok()?;
    Some(sha256)
}

async fn write(
    directory: &Path,
    sha256: &str,
    extension: &str,
    bytes: &[u8],
) -> std::io::Result<()> {
    patterm_platform::fs::create_private_dir_async(directory).await?;
    let filename = directory.join(format!("{sha256}.{extension}"));
    // A repeat keeps the existing copy fresh for retention.
    if super::touch(&filename).await.is_ok() {
        return Ok(());
    }
    let temporary = directory.join(format!(".{}.part", uuid::Uuid::new_v4()));
    let written = async {
        let mut file = patterm_platform::fs::create_new_private_async(&temporary).await?;
        file.write_all(bytes).await?;
        file.flush().await?;
        tokio::fs::rename(&temporary, &filename).await
    }
    .await;
    if written.is_err() {
        let _ = tokio::fs::remove_file(&temporary).await;
    }
    written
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
