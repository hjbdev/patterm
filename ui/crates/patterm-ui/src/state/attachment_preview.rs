//! Small local thumbnails for composer image attachments before send.
//!
//! Pasted images arrive as bytes, while picked and dropped files arrive as Rune
//! [`FileHandle`](rune::FileHandle)s. Each image decodes once through the shared
//! [`rune::ImageCache`] into a bounded 44pt tile, either from those bytes or from a local
//! filesystem path via `file_scaled_with_limits`. The resulting [`rune::Image`] lives on its
//! [`ComposerAttachment`](super::conversation::ComposerAttachment), so it is dropped with its
//! draft and can never show in another thread or host. No network request is made here.

#[cfg(not(target_arch = "wasm32"))]
use std::io::Read;

use rune::{Image, ImageLimits};

use super::AppState;
use crate::net::UploadFile;

/// Composer chip thumbnail box in points (`views/composer.rs` draws 44 × 36).
pub(crate) const THUMBNAIL_PT: f32 = 44.0;

/// Decode at 2× for sharp HiDPI tiles; the bounded output stays tiny.
const THUMBNAIL_SCALE: f32 = 2.0;

/// Encoded images larger than this are not previewed. The server caps non-video uploads at
/// 10 MiB anyway; pasted clipboard images use the same bound.
const MAX_THUMBNAIL_BYTES: u64 = 10 * 1024 * 1024;

/// Decoder bounds for a thumbnail: the output is the 44pt tile; the source caps reject
/// decompression bombs before allocating a huge buffer. Animations decode only frame 0.
const THUMBNAIL_LIMITS: ImageLimits = ImageLimits::new()
    .with_max_side(96)
    .with_max_pixels(96 * 96)
    .with_max_alloc(64 * 1024)
    .with_max_source_side(8192)
    .with_max_source_pixels(36_000_000)
    .with_max_source_alloc(64 * 1024 * 1024)
    .with_first_frame_only(true);

/// Raster formats safe to decode for a composer thumbnail. Deliberately excludes SVG and HTML,
/// matching stored transcript images.
const THUMBNAIL_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

pub(crate) fn thumbnail_mime(mime: &str) -> bool {
    let essence = mime.split(';').next().unwrap_or("").trim();
    THUMBNAIL_MIMES
        .iter()
        .any(|allowed| essence.eq_ignore_ascii_case(allowed))
}

impl AppState {
    /// Build a thumbnail from image bytes already in memory (a clipboard paste or shell paste).
    pub(crate) fn thumbnail_from_bytes(&self, mime: &str, bytes: Vec<u8>) -> Option<Image> {
        if !thumbnail_mime(mime)
            || bytes.is_empty()
            || bytes.len() as u64 > MAX_THUMBNAIL_BYTES
        {
            return None;
        }
        Some(self.images.load_scaled_with_limits(
            bytes,
            THUMBNAIL_PT,
            THUMBNAIL_SCALE,
            THUMBNAIL_LIMITS,
        ))
    }

    /// Prepare the one decode for an upload that is being attached. `bytes` carries a clipboard
    /// image we already hold; otherwise a local path decodes on the cache worker, and handles
    /// without a path (memory fixtures, Android providers, web pickers) read a bounded amount
    /// once. The returned handle is stored on the attachment at creation time, never decoded
    /// from the view.
    pub(crate) fn prepare_upload_thumbnail(
        &self,
        id: &str,
        mime: &str,
        size: Option<u64>,
        file: &UploadFile,
        bytes: Option<Vec<u8>>,
    ) -> Option<Image> {
        if !thumbnail_mime(mime) || size.is_some_and(|s| s > MAX_THUMBNAIL_BYTES) {
            return None;
        }
        if let Some(bytes) = bytes {
            return self.thumbnail_from_bytes(mime, bytes);
        }
        match file {
            UploadFile::Handle(handle) => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    if let Some(path) = handle.path() {
                        return self.thumbnail_from_path(path, mime, handle.size());
                    }
                    let bytes = read_preview_bytes(handle)?;
                    self.thumbnail_from_bytes(mime, bytes)
                }
                #[cfg(target_arch = "wasm32")]
                {
                    if handle.size().is_none_or(|s| s > MAX_THUMBNAIL_BYTES) {
                        return None;
                    }
                    let handle = handle.clone();
                    let id = id.to_owned();
                    let mime = mime.to_owned();
                    wasm_bindgen_futures::spawn_local(async move {
                        let bytes = match handle.read().await {
                            Ok(bytes)
                                if !bytes.is_empty()
                                    && bytes.len() as u64 <= MAX_THUMBNAIL_BYTES =>
                            {
                                Some(bytes)
                            }
                            _ => None,
                        };
                        queue_web_thumbnail(id, mime, bytes);
                    });
                    None
                }
            }
            UploadFile::Web(file) => {
                #[cfg(target_arch = "wasm32")]
                {
                    if file.size() > MAX_THUMBNAIL_BYTES {
                        return None;
                    }
                    let file = file.clone();
                    let id = id.to_owned();
                    let mime = mime.to_owned();
                    wasm_bindgen_futures::spawn_local(async move {
                        let bytes = file.read(MAX_THUMBNAIL_BYTES as usize).await;
                        queue_web_thumbnail(id, mime, bytes);
                    });
                    None
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = (id, file);
                    None
                }
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn thumbnail_from_path(
        &self,
        path: &std::path::Path,
        _mime: &str,
        size: Option<u64>,
    ) -> Option<Image> {
        if size.is_some_and(|s| s > MAX_THUMBNAIL_BYTES) {
            return None;
        }
        Some(self.images.file_scaled_with_limits(
            path,
            THUMBNAIL_PT,
            THUMBNAIL_SCALE,
            THUMBNAIL_LIMITS,
        ))
    }

    /// Hand async web-preview results to the attachment that asked for them. The id is unique
    /// per attachment and searched in every draft state, so a late result cannot land on the
    /// composer currently showing after a thread or host switch.
    pub(super) fn attachment_preview_poll(&mut self) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            let pending = drain_web_thumbnails();
            let mut changed = false;
            for (id, mime, bytes) in pending {
                let Some(bytes) = bytes else { continue };
                let Some(image) = self.thumbnail_from_bytes(&mime, bytes) else {
                    continue;
                };
                if let Some(attachment) = self.composer_attachment_mut(&id) {
                    attachment.thumbnail = Some(image);
                    changed = true;
                }
            }
            changed
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            false
        }
    }
}

/// Read at most one thumbnail-sized file from a handle without a local path.
#[cfg(not(target_arch = "wasm32"))]
fn read_preview_bytes(handle: &rune::FileHandle) -> Option<Vec<u8>> {
    if handle.size().is_some_and(|size| size > MAX_THUMBNAIL_BYTES) {
        return None;
    }
    let reader = handle.reader().ok()?;
    let mut bytes = Vec::new();
    reader
        .take(MAX_THUMBNAIL_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_THUMBNAIL_BYTES {
        return None;
    }
    Some(bytes)
}

#[cfg(target_arch = "wasm32")]
mod web {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use rune::Waker;

    thread_local! {
        static RESULTS: RefCell<VecDeque<(String, String, Option<Vec<u8>>)>> =
            const { RefCell::new(VecDeque::new()) };
        static WAKER: RefCell<Option<Waker>> = const { RefCell::new(None) };
    }

    pub(super) fn set_waker(waker: Waker) {
        WAKER.with(|slot| slot.replace(Some(waker)));
    }

    pub(super) fn queue(id: String, mime: String, bytes: Option<Vec<u8>>) {
        RESULTS.with(|queue| queue.borrow_mut().push_back((id, mime, bytes)));
        if let Some(waker) = WAKER.with(|slot| slot.borrow().clone()) {
            waker();
        }
    }

    pub(super) fn drain() -> Vec<(String, String, Option<Vec<u8>>)> {
        RESULTS.with(|queue| queue.borrow_mut().drain(..).collect())
    }
}

#[cfg(target_arch = "wasm32")]
use web::{drain as drain_web_thumbnails, queue as queue_web_thumbnail};

/// Register the runtime waker used when async web preview reads finish.
pub(crate) fn set_waker(_waker: rune::Waker) {
    #[cfg(target_arch = "wasm32")]
    web::set_waker(_waker);
}
