//! Images: project logos (`ProjectLogo.vue`) and bot pictures (`BotAvatar.vue`) from data
//! URLs, plus the stored transcript images (`TranscriptImage.vue`, `transcriptImages.ts`)
//! that arrive by hash and are read from `GET /api/transcript-images/{sha256}`. Every
//! image decodes once through the shared, content-addressed `rune::ImageCache`.
//!
//! A transcript image never carries its bytes in a row: the row names a SHA-256, this module
//! validates it, asks the server for `{ mime, data }`, and keeps only allow-listed raster
//! formats. Agent-supplied SVG is refused here even though an HTML `<img>` would accept it:
//! Rune would have to parse it, and no transcript surface needs vector images. Nothing is
//! written to disk, nothing is executed, and a missing or pruned image is a quiet
//! "No longer stored" tile rather than a broken frame.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use patterm_protocol::conversation::{Message, Tool};
use rune::Image;
use rune_kit::zoom_pan::ZoomPan;
use serde_json::Value;

use super::{AppState, ConnState};
use crate::net::{NetClient, NetCommand};

/// The image types a project logo or bot picture may carry (`projects/logo.rs`,
/// `app/Bots/BotAvatar.ts`).
const MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/svg+xml"];

/// Device pixels per point the images rasterise at: sharp on HiDPI, mipped down elsewhere.
const IMAGE_SCALE: f32 = 2.0;

/// Raster formats a stored transcript image may carry. The server already validates the
/// upload; this is the client's own bound, so a compromised or paired host cannot hand the
/// UI a format the decoder was not audited for. Deliberately excludes SVG and HTML.
const TRANSCRIPT_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// Still transcript images decode at a lightbox-sized budget, at most 2048 device pixels a
/// side; all smaller uses mipped down.
const TRANSCRIPT_DECODE_PT: f32 = 1024.0;

/// Base64 payload guard, so an enormous or hostile reply cannot exhaust memory before the
/// decoder's own limits apply.
const MAX_BASE64_LEN: usize = (10_usize * 1024 * 1024).div_ceil(3) * 4;

/// A few conversations' worth of images stay decoded. `ImageCache` itself deduplicates by
/// content; this bounds the request bookkeeping and handle set.
const CACHE_LIMIT: usize = 64;

/// Decoded pixels kept for images away from the viewport. Those near it always stay.
const CACHE_BYTES: usize = 192 * 1024 * 1024;

/// Images a gallery may collect from one conversation.
const GALLERY_LIMIT: usize = 40;

impl AppState {
    /// Decode a `data:` image URL into a cached image drawn up to `size_pt` square.
    /// Returns `None` for anything that is not a supported image data URL; a pending
    /// image paints nothing until its decoder wakes the app.
    pub fn decode_data_url(&self, data_url: &str, size_pt: f32) -> Option<Image> {
        let (mime, bytes) = parse_data_url(data_url)?;
        let image = self.images.load_mime(bytes, &mime, size_pt, IMAGE_SCALE);
        image.error().is_none().then_some(image)
    }

    /// Rasterise SVG markup the app builds itself, such as a bot's face.
    pub fn svg_image(&self, svg: &str, size_pt: f32) -> Image {
        self.images.svg(svg.as_bytes().to_vec(), size_pt, IMAGE_SCALE)
    }

    /// A loaded transcript image's pixel size, without asking the server for it.
    pub fn media_ready_size(&self, sha256: &str) -> Option<[u32; 2]> {
        self.media.size(sha256)
    }

    /// A transcript tile came near the viewport, or left it.
    pub fn media_tile_near(&self, tile: &str, sha256: &str, near: bool) {
        self.media.set_near(self.selected_session_id.as_deref(), tile, sha256, near);
    }

    /// [`Self::transcript_image`] for a transcript tile, which asks the server only once the
    /// tile is near the viewport. Away from it, an image already decoded still shows.
    pub fn transcript_tile_image(&self, tile: &str, item: &MediaItem) -> Option<Image> {
        if self.media.is_near(tile) {
            return self.transcript_image(&item.sha256, item.name.as_deref());
        }
        self.media.peek(&item.sha256).filter(|image| image.error().is_none())
    }

    /// A decoder wakes the app without changing its state: whether the view needs another run.
    pub(super) fn poll_media(&self) -> bool {
        self.media.decoded()
    }

    /// The decoded handle for a stored transcript image, asking the server for it once.
    ///
    /// A view may call this on every frame: the first call sends `GET
    /// /api/transcript-images/{sha256}`, later calls read the cache, and the reply wakes the
    /// app so the tile paints. `None` while the image is loading, after it failed, or for a
    /// hash that is not a stored image's.
    pub fn transcript_image(&self, sha256: &str, _name: Option<&str>) -> Option<Image> {
        if !valid_image_hash(sha256) {
            // Inline files reach the viewer only after the Markdown image has loaded.
            return sha256.starts_with("inline:").then(|| self.media.ready(sha256)).flatten();
        }
        let net = self.net.as_ref().filter(|_| self.conn == ConnState::Live);
        self.media
            .load_image(net, sha256, || format!("/api/transcript-images/{sha256}"))
    }

    pub(crate) fn reply_images(&self, md: rune_kit::Markdown, tile: &str) -> rune_kit::Markdown {
        let Some(session) = self.active_session().filter(|s| s.host.is_none()) else {
            return md;
        };
        let process = session.process_id.clone();
        let media = self.media.clone();
        let tile = tile.to_owned();
        let net = self.net.clone().filter(|_| self.conn == ConnState::Live);
        let owner = process.clone();
        md.images(move |src| {
            let (key, path) = reply_image_route(&owner, src)?;
            let near = {
                let mut inner = media.lock();
                if let Some(keys) = inner.near.get_mut(&tile) {
                    keys.insert(key.clone());
                    true
                } else {
                    false
                }
            };
            if near {
                media.load_image(net.as_ref(), &key, || path)
            } else {
                media.peek(&key)
            }
        })
        .image_frame(move |el, frame| {
            let Some((key, _)) = reply_image_route(&process, frame.src) else {
                return el;
            };
            let name = frame.alt.to_owned();
            let owner = process.clone();
            el.on_press(move |st: &mut AppState, _: &mut rune::Tx| {
                if st.active_agent_process_id() == Some(owner.as_str()) {
                    st.open_media_viewer(
                        vec![MediaItem {
                            sha256: key.clone(),
                            name: Some(name.clone()),
                            width: None,
                            height: None,
                            caption: None,
                        }],
                        0,
                    );
                }
            })
        })
    }

    /// How a stored transcript image stands: loading, ready, or no longer stored.
    pub fn transcript_media_status(&self, sha256: &str) -> MediaStatus {
        self.media.status(sha256)
    }

    /// Why a stored transcript image is unavailable, when it failed.
    pub fn transcript_media_error(&self, sha256: &str) -> Option<String> {
        self.media.error(sha256)
    }

    /// The image viewer, when it is open for `owner` (the agent process whose conversation
    /// opened it). A viewer left over from another agent is treated as closed.
    pub fn media_viewer(&self, owner: Option<&str>) -> Option<MediaViewer> {
        self.media.viewer(owner)
    }

    pub(crate) fn with_media_zoom<T>(&self, f: impl FnOnce(&mut ZoomPan) -> T) -> T {
        f(&mut self.media.lock().viewer_zoom)
    }

    pub fn viewing_image(&self, sha: &str) -> bool {
        let inner = self.media.lock();
        inner.viewer_owner.as_deref() == self.active_agent_process_id()
            && inner
                .viewer
                .as_ref()
                .and_then(|v| v.items.get(v.index))
                .is_some_and(|item| item.sha256 == sha)
    }

    /// Open the lightbox on `items[index]`, owned by the conversation now showing.
    pub fn open_media_viewer(&self, items: Vec<MediaItem>, index: usize) {
        let owner = self.active_agent_process_id().map(str::to_owned);
        self.media.open(owner, items, index);
    }

    /// Close the lightbox.
    pub fn close_media_viewer(&self) {
        self.media.close();
    }

    /// Step the lightbox by `delta`, wrapping around its gallery.
    pub fn step_media_viewer(&self, delta: isize) {
        self.media.step(delta);
    }

    pub fn retry_media(&self, hash: &str) {
        let mut inner = self.media.lock();
        if inner.entries.get(hash).is_some_and(|entry| entry.status == MediaStatus::Failed) {
            inner.entries.remove(hash);
        }
    }

    // A previous connection may finish a download after sign-out.
    pub(super) fn media_response(
        &self,
        key: &str,
        ok: bool,
        result: Option<&Value>,
        error: Option<&str>,
    ) {
        if let Some((generation, hash)) = key.split_once(':')
            && generation == self.media.generation
        {
            self.on_media_reply(hash, ok, result, error);
        }
    }

    fn on_media_reply(&self, sha256: &str, ok: bool, result: Option<&Value>, error: Option<&str>) {
        if !valid_image_hash(sha256)
            && !(sha256.starts_with("inline:") && self.media.lock().entries.contains_key(sha256))
        {
            return;
        }
        if !ok {
            self.media.fail(sha256, error.unwrap_or("This image is no longer stored"));
            return;
        }
        let Some((mime, data)) = parse_image_reply(result) else {
            self.media.fail(sha256, "This image is no longer stored");
            return;
        };
        if data.len() > MAX_BASE64_LEN {
            self.media.fail(sha256, "This image is too large to show");
            return;
        }
        let Some(bytes) = decode_base64(data.as_bytes()) else {
            self.media.fail(sha256, "This image is no longer stored");
            return;
        };
        if bytes.is_empty() {
            self.media.fail(sha256, "This image is no longer stored");
            return;
        }
        // `load_scaled` keeps only an animation's first frame.
        let image = if matches!(mime.as_str(), "image/gif" | "image/webp") {
            self.images.load(bytes)
        } else {
            self.images.load_scaled(bytes, TRANSCRIPT_DECODE_PT, IMAGE_SCALE)
        };
        self.media.accept(sha256, image);
    }
}

/// A stored image a transcript can show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaItem {
    pub sha256: String,
    pub name: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// The tool that returned this image, or None for a user attachment.
    pub caption: Option<String>,
}

impl MediaItem {
    pub fn new(
        sha256: &str,
        name: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
        caption: Option<String>,
    ) -> Option<Self> {
        valid_image_hash(sha256).then(|| Self {
            sha256: sha256.to_owned(),
            name: name.filter(|n| !n.trim().is_empty()),
            width,
            height,
            caption,
        })
    }
}

/// Keep images with the tool that returned them, including in older transcript pages.
pub(super) fn tool_media(tool: &Tool) -> impl Iterator<Item = MediaItem> + '_ {
    let mut seen = HashSet::new();
    tool.images
        .iter()
        .filter_map(move |image| {
            if !seen.insert(image.sha256.as_str()) {
                return None;
            }
            MediaItem::new(
                &image.sha256,
                image.name.clone(),
                image.width,
                image.height,
                Some(tool.name.clone()),
            )
        })
        .take(GALLERY_LIMIT)
}

/// The stored images a conversation mentions, in transcript order: tool images first, then
/// image attachments, each hash once. The viewer's gallery is this list.
pub fn conversation_media(messages: &[Message]) -> Vec<MediaItem> {
    let mut out: Vec<MediaItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    {
        let mut push = |item: MediaItem| {
            if out.len() >= GALLERY_LIMIT || !seen.insert(item.sha256.clone()) {
                return;
            }
            out.push(item);
        };
        for message in messages {
            if let Some(tool) = &message.tool {
                tool_media(tool).for_each(&mut push);
            }
            for attachment in &message.attachments {
                let Some(sha256) = attachment.get("sha256").and_then(Value::as_str) else {
                    continue;
                };
                let mime = attachment.get("mime").and_then(Value::as_str).unwrap_or("");
                let kind = attachment.get("type").and_then(Value::as_str).unwrap_or("");
                if !(mime.starts_with("image/") || matches!(kind, "image" | "localImage")) {
                    continue;
                }
                if let Some(item) = MediaItem::new(
                    sha256,
                    attachment.get("name").and_then(Value::as_str).map(str::to_owned),
                    attachment.get("width").and_then(Value::as_u64).map(|v| v as u32),
                    attachment.get("height").and_then(Value::as_u64).map(|v| v as u32),
                    None,
                ) {
                    push(item);
                }
            }
        }
    }
    out
}

/// A gallery as the lightbox shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaViewer {
    pub items: Vec<MediaItem>,
    pub index: usize,
}

/// The state of one stored image's read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaStatus {
    /// Asked for, waiting on the server.
    #[default]
    Loading,
    /// Decoded, or decoding: an `Image` handle exists.
    Ready,
    /// Gone, refused, or never obtainable here.
    Failed,
}

/// Tracks which transcript images have been asked for and which decoded, plus the open
/// lightbox. `ImageCache` owns the pixels; this owns only the request bookkeeping.
#[derive(Clone)]
pub struct MediaStore {
    generation: String,
    inner: Arc<Mutex<MediaInner>>,
}

#[derive(Default)]
struct MediaInner {
    entries: HashMap<String, MediaEntry>,
    viewer: Option<MediaViewer>,
    viewer_owner: Option<String>,
    viewer_zoom: ZoomPan,
    /// Transcript tiles near the viewport and the image each shows, for the session
    /// `near_owner`, whose transcript they are mounted in.
    near: HashMap<String, HashSet<String>>,
    near_owner: Option<String>,
    /// Sizes of images decoded so far. They outlive the pixels, so a tile keeps its shape.
    sizes: HashMap<String, [u32; 2]>,
    tick: u64,
}

struct MediaEntry {
    image: Option<Image>,
    /// The image's decoder has yet to finish, or [`MediaStore::decoded`] to notice.
    decoding: bool,
    status: MediaStatus,
    /// Why it failed, for the tile's tooltip.
    error: Option<String>,
    /// Failed only because this client was offline, so a later connection may retry.
    offline: bool,
    used: u64,
}

impl MediaEntry {
    /// Downloading, or decoding with its memory use still unknown.
    fn in_flight(&self) -> bool {
        self.decoding || self.status == MediaStatus::Loading
    }
}

impl Default for MediaStore {
    fn default() -> Self {
        Self {
            generation: super::uuid::new_v4(),
            inner: Arc::default(),
        }
    }
}

impl MediaStore {
    /// Keep decoded pictures in place. Old HTTP replies cannot fill a new request.
    pub(super) fn disconnect(&mut self) {
        self.generation = super::uuid::new_v4();
        self.lock().entries.retain(|_, entry| entry.image.is_some());
    }

    /// A new connection's store. Tiles still mounted won't report coming near again, so it
    /// remembers which are.
    pub(super) fn emptied(&self) -> Self {
        let inner = self.lock();
        Self {
            inner: Arc::new(Mutex::new(MediaInner {
                near: inner.near.clone(),
                near_owner: inner.near_owner.clone(),
                ..MediaInner::default()
            })),
            ..Self::default()
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MediaInner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn load_image(
        &self,
        net: Option<&NetClient>,
        key: &str,
        path: impl FnOnce() -> String,
    ) -> Option<Image> {
        if let Some(image) = self.ready(key) {
            if image.error().is_none() {
                return Some(image);
            }
            self.fail(key, "This image could not be decoded");
            return None;
        }
        if self.should_request(key, net.is_some()) {
            if let Some(net) = net {
                self.mark_requested(key);
                net.send(NetCommand::HttpGet {
                    id: format!("media:{}:{key}", self.generation),
                    path: path(),
                });
            } else {
                self.fail_offline(key);
            }
        }
        None
    }

    fn ready(&self, sha256: &str) -> Option<Image> {
        let mut inner = self.lock();
        let used = inner.next_tick();
        let entry = inner.entries.get_mut(sha256)?;
        if entry.status != MediaStatus::Ready {
            return None;
        }
        entry.used = used;
        entry.image.clone()
    }

    /// A decoded image, without marking it used.
    fn peek(&self, sha256: &str) -> Option<Image> {
        self.lock().entries.get(sha256)?.image.clone()
    }

    fn size(&self, sha256: &str) -> Option<[u32; 2]> {
        let mut inner = self.lock();
        if let Some(size) = inner.sizes.get(sha256) {
            return Some(*size);
        }
        let size = inner.entries.get(sha256)?.image.as_ref()?.size()?;
        inner.sizes.insert(sha256.to_owned(), size);
        Some(size)
    }

    fn set_near(&self, owner: Option<&str>, tile: &str, sha256: &str, near: bool) {
        let mut inner = self.lock();
        // Tiles unmounted with their conversation never report leaving.
        if inner.near_owner.as_deref() != owner {
            inner.near.clear();
            inner.near_owner = owner.map(str::to_owned);
        }
        if near {
            // One Markdown row can contain several images.
            let keys = inner.near.entry(tile.to_owned()).or_default();
            if !sha256.is_empty() {
                keys.clear();
                keys.insert(sha256.to_owned());
            }
        } else {
            inner.near.remove(tile);
            inner.trim();
        }
    }

    fn is_near(&self, tile: &str) -> bool {
        self.lock().near.contains_key(tile)
    }

    fn status(&self, sha256: &str) -> MediaStatus {
        self.lock().entries.get(sha256).map(|entry| entry.status).unwrap_or_default()
    }

    fn error(&self, sha256: &str) -> Option<String> {
        self.lock().entries.get(sha256).and_then(|entry| entry.error.clone())
    }

    fn should_request(&self, sha256: &str, online: bool) -> bool {
        let mut inner = self.lock();
        // Decode pressure should not grow with the number of images in a thread.
        if online && inner.entries.values().filter(|e| e.in_flight()).take(2).count() == 2 {
            return false;
        }
        if !inner.entries.contains_key(sha256) {
            return true;
        }
        let retry = inner
            .entries
            .get(sha256)
            .is_some_and(|entry| online && entry.status == MediaStatus::Failed && entry.offline);
        if retry {
            inner.entries.remove(sha256);
            return true;
        }
        false
    }

    fn mark_requested(&self, sha256: &str) {
        let mut inner = self.lock();
        if inner.entries.contains_key(sha256) {
            return;
        }
        let used = inner.next_tick();
        inner.entries.insert(
            sha256.to_owned(),
            MediaEntry {
                image: None,
                decoding: false,
                status: MediaStatus::Loading,
                error: None,
                offline: false,
                used,
            },
        );
        inner.trim();
    }

    fn fail(&self, sha256: &str, error: &str) {
        self.settle(sha256, MediaStatus::Failed, Some(error.to_owned()), false);
    }

    fn fail_offline(&self, sha256: &str) {
        self.settle(
            sha256,
            MediaStatus::Failed,
            Some("Not available offline".to_owned()),
            true,
        );
    }

    fn settle(&self, sha256: &str, status: MediaStatus, error: Option<String>, offline: bool) {
        let mut inner = self.lock();
        let used = inner.next_tick();
        let entry = inner.entries.entry(sha256.to_owned()).or_insert(MediaEntry {
            image: None,
            decoding: false,
            status: MediaStatus::Loading,
            error: None,
            offline: false,
            used,
        });
        entry.status = status;
        entry.error = error;
        entry.offline = offline;
        entry.used = used;
        inner.trim();
    }

    fn accept(&self, sha256: &str, image: Image) {
        self.settle(sha256, MediaStatus::Ready, None, false);
        if let Some(entry) = self.lock().entries.get_mut(sha256) {
            entry.image = Some(image);
            entry.decoding = true;
        }
    }

    /// Whether an image finished decoding since the last call, so the next can be asked for.
    fn decoded(&self) -> bool {
        let mut inner = self.lock();
        let mut any = false;
        for entry in inner.entries.values_mut().filter(|entry| entry.decoding) {
            // A decoder publishes the size just before the picture can be drawn.
            let done = |image: &Image| image.is_ready() || image.error().is_some();
            if entry.image.as_ref().is_none_or(done) {
                entry.decoding = false;
                any = true;
            }
        }
        if any {
            inner.trim();
        }
        any
    }

    fn viewer(&self, owner: Option<&str>) -> Option<MediaViewer> {
        let inner = self.lock();
        if inner.viewer_owner.as_deref() != owner {
            return None;
        }
        inner.viewer.clone()
    }

    fn open(&self, owner: Option<String>, items: Vec<MediaItem>, index: usize) {
        let mut inner = self.lock();
        inner.viewer_zoom = ZoomPan::default();
        if items.is_empty() {
            inner.viewer = None;
            inner.viewer_owner = None;
            return;
        }
        let index = index.min(items.len() - 1);
        inner.viewer = Some(MediaViewer { items, index });
        inner.viewer_owner = owner;
    }

    fn close(&self) {
        let mut inner = self.lock();
        inner.viewer = None;
        inner.viewer_owner = None;
        inner.viewer_zoom = ZoomPan::default();
    }

    fn step(&self, delta: isize) {
        let mut inner = self.lock();
        let Some(viewer) = &mut inner.viewer else {
            return;
        };
        let count = viewer.items.len();
        if count <= 1 {
            return;
        }
        let next = viewer.index as isize + delta;
        let next = next.rem_euclid(count as isize) as usize;
        if viewer.index != next {
            viewer.index = next;
            inner.viewer_zoom = ZoomPan::default();
        }
    }
}

impl MediaInner {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    /// Drop the images used longest ago, never one near the viewport or open in the viewer.
    fn trim(&mut self) {
        let bytes = |entry: &MediaEntry| entry.image.as_ref().map_or(0, Image::decoded_bytes);
        let mut count = self.entries.len();
        let mut total: usize = self.entries.values().map(bytes).sum();
        if count <= CACHE_LIMIT && total <= CACHE_BYTES {
            return;
        }
        let viewed = self.viewer.as_ref().and_then(|v| v.items.get(v.index));
        let keep: HashSet<&str> = self
            .near
            .values()
            .flatten()
            .map(String::as_str)
            .chain(viewed.map(|item| item.sha256.as_str()))
            .collect();
        let mut by_use: Vec<(String, u64, usize)> = self
            .entries
            .iter()
            .filter(|(key, _)| !keep.contains(key.as_str()))
            .map(|(key, entry)| (key.clone(), entry.used, bytes(entry)))
            .collect();
        by_use.sort_by_key(|(_, used, _)| *used);
        for (key, _, size) in by_use {
            if count <= CACHE_LIMIT && total <= CACHE_BYTES {
                break;
            }
            self.entries.remove(&key);
            count -= 1;
            total -= size;
        }
    }
}

/// Markdown never opens a desktop file or an external URL. The owning
/// server resolves paths inside the agent's working directory.
fn reply_image_route(process: &str, src: &str) -> Option<(String, String)> {
    use super::url_encode_component;
    if src.len() > 4096 || process.is_empty() || process.contains(':') {
        return None;
    }
    let raw = src.split(['?', '#']).next()?;
    let path = String::from_utf8(percent_decode(raw)).ok()?;
    if let Some(hash) = path.strip_prefix("/api/transcript-images/") {
        return valid_sha256(hash).then(|| (hash.to_owned(), path.clone()));
    }
    let path = path.strip_prefix("file://").filter(|p| p.starts_with('/')).unwrap_or(&path);
    if path.is_empty()
        || path.starts_with("//")
        || path.contains([':', '\\'])
        || path.chars().any(char::is_control)
        || path.split('/').any(|p| p == "..")
    {
        return None;
    }
    let process = url_encode_component(process);
    let path = url_encode_component(path);
    Some((
        format!("inline:{process}:{path}"),
        format!("/api/agents/{process}/image?path={path}"),
    ))
}

/// A stored image's SHA-256, exactly as Patterm stores it: lowercase hex, 64 digits.
pub fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A stored image's hash as a row names it: bare, or `host:hash` for one on a paired host,
/// which this server relays. Nothing else reaches a request path.
pub fn valid_image_hash(value: &str) -> bool {
    match value.split_once(':') {
        Some((host, hash)) => {
            // `valid_host_name` in the server's `pairing/hosts.rs`.
            (1..=32).contains(&host.len())
                && host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !host.starts_with('-')
                && !host.ends_with('-')
                && valid_sha256(hash)
        }
        None => valid_sha256(value),
    }
}

/// `integrated_image`'s `{ mime, data }`, with the MIME allow-listed.
fn parse_image_reply(result: Option<&Value>) -> Option<(String, String)> {
    let result = result?;
    let mime = result.get("mime")?.as_str()?.trim().to_ascii_lowercase();
    if !TRANSCRIPT_MIMES.contains(&mime.as_str()) {
        return None;
    }
    let data = result.get("data")?.as_str()?;
    (!data.is_empty() && data.len() <= MAX_BASE64_LEN).then(|| (mime, data.to_owned()))
}

/// Split a `data:<mime>[;params][;base64],<payload>` URL into its MIME type and bytes.
pub(crate) fn parse_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.trim().strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let mut parts = meta.split(';');
    let mime = parts.next()?.trim().to_ascii_lowercase();
    if !MIMES.contains(&mime.as_str()) {
        return None;
    }
    let base64 = parts.any(|p| p.trim().eq_ignore_ascii_case("base64"));
    let bytes = if base64 {
        decode_base64(&percent_decode(payload))?
    } else {
        percent_decode(payload)
    };
    (!bytes.is_empty()).then_some((mime, bytes))
}

/// Standard (and URL-safe) base64, ignoring whitespace and padding.
fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in input {
        if c.is_ascii_whitespace() || c == b'=' {
            continue;
        }
        acc = (acc << 6) | value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// `%XX` escapes to bytes; anything else passes through.
fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A 1×1 opaque red PNG.
    const RED_PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

    #[test]
    fn base64_round_trips_known_text() {
        assert_eq!(decode_base64(b"aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
        assert_eq!(decode_base64(b"YQ").unwrap(), b"a");
        assert!(decode_base64(b"a*b").is_none());
    }

    #[test]
    fn rejects_unsupported_or_malformed_urls() {
        assert!(parse_data_url("https://example.com/logo.png").is_none());
        assert!(parse_data_url("data:text/html;base64,PGI+").is_none());
        assert!(parse_data_url("data:image/png;base64").is_none());
    }

    #[test]
    fn decodes_png_and_svg_data_urls() {
        let s = AppState::live();
        let png = s.decode_data_url(RED_PNG, 32.0).expect("png");
        assert_eq!(png.wait(), Ok([1, 1]));

        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#123456"/></svg>"##;
        let utf8 = format!(
            "data:image/svg+xml;utf8,{}",
            svg.replace('#', "%23").replace('"', "%22")
        );
        let img = s.decode_data_url(&utf8, 16.0).expect("utf8 svg");
        assert!(img.wait().is_ok());

        let b64 = format!("data:image/svg+xml;base64,{}", encode_base64(svg.as_bytes()));
        let img = s.decode_data_url(&b64, 16.0).expect("base64 svg");
        assert!(img.wait().is_ok());
    }

    fn encode_base64(bytes: &[u8]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let v = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(A[(v >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    const IMAGE_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn png_payload() -> &'static str {
        RED_PNG.rsplit_once(',').expect("payload").1
    }

    fn message_with_image(sha: &str) -> patterm_protocol::conversation::Message {
        use patterm_protocol::conversation::{ImageRef, Message, MessageKind, Role, Tool};
        let mut tool = Tool::new("Read");
        tool.images.push(ImageRef {
            sha256: sha.to_owned(),
            mime: "image/png".into(),
            size: 68,
            name: Some("shot.png".into()),
            width: Some(1),
            height: Some(1),
        });
        let mut message = Message::new("m1", Role::Assistant, MessageKind::Tool, "");
        message.tool = Some(tool);
        message
    }

    #[test]
    fn only_lowercase_sha256_names_are_stored_images() {
        assert!(valid_sha256(IMAGE_SHA));
        assert!(!valid_sha256("AAA"));
        assert!(!valid_sha256(&"A".repeat(64)));
        assert!(!valid_sha256(&"g".repeat(64)));
        assert!(!valid_sha256("../etc/passwd"));
    }

    #[test]
    fn a_paired_hosts_images_keep_its_name() {
        for host in ["workstation", "gpu-1", "a", &"h".repeat(32)] {
            assert!(valid_image_hash(&format!("{host}:{IMAGE_SHA}")), "{host}");
        }
        assert!(valid_image_hash(IMAGE_SHA));
        for host in [
            "",
            "-gpu",
            "gpu-",
            "GPU",
            "a/b",
            "..",
            "a%2f",
            "a?b",
            "a b",
            "a:b",
            "é",
            &"h".repeat(33),
        ] {
            assert!(!valid_image_hash(&format!("{host}:{IMAGE_SHA}")), "{host}");
        }
        for hash in ["", "aaa", &"A".repeat(64), &"a".repeat(65)] {
            assert!(!valid_image_hash(&format!("workstation:{hash}")), "{hash}");
        }

        let s = AppState::live();
        let hash = format!("workstation:{IMAGE_SHA}");
        use crate::state::gallery::media_path;
        assert_eq!(
            media_path("workstation:p", &hash),
            Some(format!(
                "/api/projects/workstation%3Ap/media/workstation%3A{IMAGE_SHA}"
            ))
        );
        assert_eq!(
            media_path("p", IMAGE_SHA),
            Some(format!("/api/projects/p/media/{IMAGE_SHA}"))
        );
        assert!(media_path("desk:p", &hash).is_none());
        assert!(media_path("p", &hash).is_none());
        let reply = json!({ "mime": "image/png", "data": png_payload() });
        s.media_response(&format!("{}:{hash}", s.media.generation), true, Some(&reply), None);
        assert!(s.transcript_image(&hash, None).is_some());
        assert!(
            s.media.peek(IMAGE_SHA).is_none(),
            "this host's own image is another one"
        );
    }

    #[test]
    fn images_away_from_the_viewport_are_dropped_first() {
        let store = MediaStore::default();
        let hash = |i: usize| format!("{i:064x}");
        let viewed = MediaItem::new(&hash(1), None, None, None, None).unwrap();
        store.set_near(Some("thread"), "tile", &hash(0), true);
        store.open(None, vec![viewed], 0);
        for i in 0..CACHE_LIMIT + 10 {
            store.fail(&hash(i), "gone");
        }
        let held = |i: usize| store.lock().entries.contains_key(&hash(i));
        assert_eq!(store.lock().entries.len(), CACHE_LIMIT);
        assert!(held(0) && held(1), "near the viewport, or open in the viewer");
        assert!(!held(2), "the oldest of the rest");

        store.set_near(Some("thread"), "tile", &hash(0), false);
        store.fail(&hash(999), "gone");
        assert!(!held(0), "out of range, it goes like any other");
    }

    #[test]
    fn stills_decode_within_the_viewers_budget() {
        // A white PNG, 3000 pixels by 2.
        let wide = "iVBORw0KGgoAAAANSUhEUgAAC7gAAAACAQAAAADgOKw9AAAAE0lEQVR42mP4PwoGAjCMBsGAAACFp+sxdo7cjwAAAABJRU5ErkJggg==";
        let s = AppState::live();
        let reply = json!({ "mime": "image/png", "data": wide });
        s.on_media_reply(IMAGE_SHA, true, Some(&reply), None);
        let image = s.transcript_image(IMAGE_SHA, None).expect("accepted");
        assert_eq!(image.wait().expect("decodes")[0], 2048);
    }

    #[test]
    fn two_images_load_at_a_time() {
        let s = AppState::live();
        let hash = |i: usize| format!("{i:064x}");
        s.media.mark_requested(&hash(0));
        s.media.mark_requested(&hash(1));
        assert!(!s.media.should_request(&hash(2), true));
        let image = s.decode_data_url(RED_PNG, 32.0).expect("png");
        while !image.is_ready() {
            std::thread::yield_now();
        }
        s.media.accept(&hash(0), image);
        assert!(!s.media.should_request(&hash(2), true), "its memory use is uncounted");
        assert!(s.poll_media(), "a finished decode runs the view again");
        assert!(s.media.should_request(&hash(2), true));
        assert!(!s.poll_media(), "once");
    }

    #[test]
    fn stale_media_after_sign_out_is_ignored() {
        let mut s = AppState::live();
        let key = format!("{}:{IMAGE_SHA}", s.media.generation);
        s.media = MediaStore::default();
        s.media_response(&key, false, None, Some("expired"));
        assert!(s.media.lock().entries.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn transcript_lightbox_centres_a_decoded_image_with_and_without_arrows() {
        use base64::Engine;
        for (width, height, count, source) in [
            (1280., 800., 2, 240),
            (390., 844., 2, 1600),
            (1280., 800., 1, 1600),
            (390., 844., 1, 120),
        ] {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(source, source / 2)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let data = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
            let mut s = AppState::demo();
            s.tab = crate::state::Tab::Conversation;
            s.mobile_screen = crate::state::MobileScreen::Detail;
            s.shell.sidebar_collapsed = false;
            s.on_media_reply(
                IMAGE_SHA,
                true,
                Some(&json!({ "mime": "image/png", "data": data })),
                None,
            );
            s.transcript_image(IMAGE_SHA, None).unwrap().wait().unwrap();
            let item = MediaItem {
                sha256: IMAGE_SHA.into(),
                name: None,
                width: None,
                height: None,
                caption: None,
            };
            s.open_media_viewer(vec![item; count], 0);
            let mut rt = rune::Runtime::new(
                s,
                crate::views::view,
                (width, height),
                rune::Env::new(true, 1.),
            );
            rt.frame(0.);
            rt.settle_all();
            rt.frame(1. / 60.);
            let [x, y, w, h] = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("conv-media-viewer-image"))
                .unwrap()
                .target;
            assert!(w > 0. && (w - h * 2.).abs() <= 1., "w={w}, h={h}");
            assert!(
                (x + w / 2. - width / 2.).abs() <= 1.,
                "width {width}, count {count}, x={x}, w={w}"
            );
            if source == 240 {
                rt.pointer_down(x + w / 2., y + h + 20.);
                rt.pointer_up(x + w / 2., y + h + 20.);
                rt.frame(1. / 60.);
                assert!(rt.state.media_viewer(rt.state.active_agent_process_id()).is_none());
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn transcript_lightbox_pinches_pans_and_resets_on_phone() {
        use base64::Engine;
        use rune::TouchPhase::{Ended, Moved, Started};

        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(300, 200)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
        let mut app = AppState::demo();
        app.tab = crate::state::Tab::Conversation;
        app.mobile_screen = crate::state::MobileScreen::Detail;
        app.on_media_reply(IMAGE_SHA, true, Some(&json!({"mime":"image/png","data":data})), None);
        app.transcript_image(IMAGE_SHA, None).unwrap().wait().unwrap();
        let item = MediaItem::new(IMAGE_SHA, None, None, None, None).unwrap();
        let items = vec![item.clone(), item];
        app.open_media_viewer(items.clone(), 0);
        let mut rt =
            rune::Runtime::new(app, crate::views::view, (390., 844.), rune::Env::new(true, 1.));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(1. / 60.);

        let rect = |rt: &rune::Runtime<AppState>, key: &str| {
            rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap().rect
        };
        let image = "conv-media-viewer-image";
        let [x, y, w, h] = rect(&rt, image);
        let anchor = x + w * 0.6;
        let mid_y = y + h / 2.;

        rt.touch(1, Started, anchor, mid_y, 0.05);
        rt.touch(1, Ended, anchor, mid_y, 0.06);
        rt.frame(1. / 60.);
        assert_eq!(rect(&rt, image), [x, y, w, h], "tapping the photo keeps it open");

        rt.touch(1, Started, anchor, mid_y, 0.1);
        rt.touch(1, Moved, anchor + 35., mid_y, 0.11);
        rt.touch(1, Ended, anchor + 35., mid_y, 0.12);
        rt.frame(1. / 60.);
        assert_eq!(rect(&rt, image), [x, y, w, h]);

        for (swipe_y, time) in [(y - 25., 0.14), (45., 0.17)] {
            rt.touch(1, Started, anchor, swipe_y, time);
            rt.touch(1, Moved, anchor + 35., swipe_y, time + 0.01);
            rt.touch(1, Ended, anchor + 35., swipe_y, time + 0.02);
            rt.frame(1. / 60.);
            assert!(
                rt.state.media_viewer(rt.state.active_agent_process_id()).is_some(),
                "a backdrop swipe keeps it open"
            );
        }

        rt.touch(1, Started, anchor - 25., mid_y, 0.2);
        rt.touch(2, Started, anchor + 25., mid_y, 0.21);
        rt.touch(1, Moved, anchor - 44., mid_y, 0.22);
        rt.touch(2, Moved, anchor + 63., mid_y, 0.23);
        rt.touch(1, Moved, anchor - 63., mid_y, 0.24);
        rt.touch(2, Ended, anchor + 63., mid_y, 0.25);
        rt.touch(1, Ended, anchor - 63., mid_y, 0.26);
        rt.frame(1. / 60.);
        let [zoom_x, _, zoom_w, _] = rect(&rt, image);
        assert!(zoom_w > w * 1.5, "pinch grows the image");
        let [visible_x, _, visible_w, _] = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(image))
            .unwrap()
            .visible;
        assert!(visible_x <= 1. && visible_w >= 389., "zoom fills the width");
        assert!(
            rt.elements().iter().all(|e| !matches!(
                e.key.as_deref(),
                Some("conv-media-prev" | "conv-media-next")
            ) || e.exiting),
            "zoom leaves no arrows to intercept a drag"
        );
        assert!(
            (zoom_x + zoom_w * 0.6 - anchor).abs() < 8.,
            "pinch stays near the fingers"
        );

        rt.touch(1, Started, anchor, mid_y, 0.3);
        rt.touch(1, Moved, anchor + 35., mid_y, 0.31);
        rt.touch(1, Ended, anchor + 35., mid_y, 0.32);
        rt.frame(1. / 60.);
        assert!(rect(&rt, image)[0] > zoom_x + 15., "a drag pans the zoomed image");

        rt.touch(1, Started, anchor - 70., mid_y, 0.33);
        rt.touch(2, Started, anchor + 70., mid_y, 0.34);
        rt.touch(1, Moved, anchor - 10., mid_y, 0.35);
        rt.touch(2, Moved, anchor + 10., mid_y, 0.36);
        rt.touch(2, Ended, anchor + 10., mid_y, 0.37);
        rt.touch(1, Ended, anchor - 10., mid_y, 0.38);
        rt.frame(1. / 60.);
        assert_eq!(rect(&rt, image), [x, y, w, h]);
        assert!(
            rect(&rt, "conv-media-prev")[2] > 0.,
            "the previous arrow returns at fit"
        );
        let [nx, ny, nw, nh] = rect(&rt, "conv-media-next");
        rt.touch(1, Started, nx + nw / 2., ny + nh / 2., 0.4);
        rt.touch(1, Ended, nx + nw / 2., ny + nh / 2., 0.41);
        rt.frame(1. / 60.);
        rt.settle_all();
        let owner = rt.state.active_agent_process_id();
        assert_eq!(rt.state.media_viewer(owner).unwrap().index, 1);
        assert_eq!(rect(&rt, image), [x, y, w, h]);

        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: Default::default(),
        });
        rt.frame(1. / 60.);
        assert!(rt.state.media_viewer(rt.state.active_agent_process_id()).is_none());

        for (i, (tap_x, tap_y)) in [
            (anchor, y - 25.),
            (anchor, y + h + 25.),
            (x - 8., mid_y - 40.),
        ]
        .into_iter()
        .enumerate()
        {
            rt.update(|st, _| st.open_media_viewer(items.clone(), 0));
            rt.frame(1. / 60.);
            rt.settle_all();
            let time = 0.5 + i as f64 * 0.1;
            rt.touch(1, Started, tap_x, tap_y, time);
            rt.touch(1, Ended, tap_x, tap_y, time + 0.01);
            rt.frame(1. / 60.);
            assert!(
                rt.state.media_viewer(rt.state.active_agent_process_id()).is_none(),
                "tapping the backdrop at {tap_x}, {tap_y} closes the fitted viewer"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn markdown_images_resolve_in_the_active_worktree_and_replace_the_placeholder() {
        let mut s = AppState::demo();
        s.tab = crate::state::Tab::Conversation;
        let process = s.active_agent_process_id().unwrap().to_owned();
        let (key, path) = reply_image_route(&process, "shots/ridge%20one.png").unwrap();
        assert_eq!(
            path,
            format!("/api/agents/{process}/image?path=shots%2Fridge%20one.png")
        );
        assert_ne!(key, reply_image_route("another", "shots/ridge%20one.png").unwrap().0);
        assert!(reply_image_route("peer:process", "shot.png").is_none());
        for src in [
            "https://example.invalid/x.png",
            "//example.invalid/x.png",
            "file://host/x.png",
            "a/%2e%2e/b.png",
            "data:image/svg+xml,bad",
            "/api/transcript-images/invalid",
        ] {
            assert!(reply_image_route(&process, src).is_none(), "{src}");
        }
        assert_eq!(
            reply_image_route(&process, "file:///work/shot.png"),
            reply_image_route(&process, "/work/shot.png")
        );
        assert_eq!(
            reply_image_route(&process, &format!("/api/transcript-images/{IMAGE_SHA}"))
                .unwrap()
                .0,
            IMAGE_SHA
        );
        s.messages = vec![crate::state::ChatRow {
            id: "image".into(),
            text: "Before\n\n![Mountain pass](shots/ridge%20one.png)\n\nAfter".into(),
            ..Default::default()
        }];
        let mut rt =
            rune::Runtime::new(s, crate::views::view, (1280., 800.), rune::Env::new(true, 1.));
        for _ in 0..5 {
            rt.frame(1. / 60.);
        }
        assert!(rt.state.media.is_near("reply-images-image"));
        assert!(rt.state.media.lock().entries.contains_key(&key));
        use base64::Engine;
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(240, 120)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
        rt.update(|st, _| {
            st.media_response(
                &format!("{}:{key}", st.media.generation),
                true,
                Some(&json!({"mime":"image/png","data":data})),
                None,
            );
            let image = st.transcript_image(&key, None).unwrap();
            // `wait` can return before the picture can be drawn.
            while !image.is_ready() {
                std::thread::yield_now();
            }
            st.poll_media();
        });
        rt.settle_all();
        rt.frame(1. / 60.);
        let [x, y, w, h] = rt
            .elements()
            .iter()
            .find(|e| e.label.as_deref() == Some("Mountain pass") && e.target[2] == 240.)
            .unwrap()
            .target;
        assert!(!rt.elements().iter().any(|e| e.text.as_deref() == Some("Mountain pass")));
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        rt.frame(1. / 60.);
        assert!(rt.state.viewing_image(&key), "{x} {y} {w} {h}");
    }

    #[test]
    fn media_reply_decodes_and_reports_a_stored_image() {
        let s = AppState::live();
        assert_eq!(s.transcript_media_status(IMAGE_SHA), MediaStatus::Loading);
        s.on_media_reply(
            IMAGE_SHA,
            true,
            Some(&json!({ "mime": "image/png", "data": png_payload() })),
            None,
        );
        assert_eq!(s.transcript_media_status(IMAGE_SHA), MediaStatus::Ready);
        let image = s.transcript_image(IMAGE_SHA, Some("shot.png")).expect("ready");
        assert_eq!(image.wait(), Ok([1, 1]));
    }

    #[test]
    fn unsupported_or_hostile_media_replies_fail_closed() {
        let s = AppState::live();
        for (mime, data) in [
            ("text/html", png_payload()),
            ("image/svg+xml", "PHN2Zz48L3N2Zz4="),
            ("image/png", "not base64 *"),
        ] {
            s.on_media_reply(IMAGE_SHA, true, Some(&json!({ "mime": mime, "data": data })), None);
            assert_eq!(
                s.transcript_media_status(IMAGE_SHA),
                MediaStatus::Failed,
                "{mime} must not decode"
            );
            assert!(s.transcript_media_error(IMAGE_SHA).is_some());
        }
        s.on_media_reply("not-a-hash", true, Some(&json!({})), None);
        assert_eq!(
            s.transcript_media_status("not-a-hash"),
            MediaStatus::Loading,
            "an invalid hash never enters the store"
        );
    }

    #[test]
    fn offline_images_retry_once_online() {
        let s = AppState::live();
        assert!(s.transcript_image(IMAGE_SHA, None).is_none());
        assert_eq!(s.transcript_media_status(IMAGE_SHA), MediaStatus::Failed);
        assert_eq!(
            s.transcript_media_error(IMAGE_SHA).as_deref(),
            Some("Not available offline")
        );
    }

    #[test]
    fn conversation_media_collects_tool_and_attachment_images_once() {
        use patterm_protocol::conversation::{Message, MessageKind, Role};
        let mut user = Message::new("u1", Role::User, MessageKind::Text, "look");
        let mut attachment = serde_json::Map::new();
        attachment.insert("sha256".into(), json!(IMAGE_SHA));
        attachment.insert("mime".into(), json!("image/png"));
        attachment.insert("name".into(), json!("attached.png"));
        attachment.insert("type".into(), json!("image"));
        user.attachments.push(attachment);
        let messages = vec![message_with_image(IMAGE_SHA), user];
        let items = conversation_media(&messages);
        assert_eq!(items.len(), 1, "the attachment repeats the tool's hash");
        assert_eq!(items[0].name.as_deref(), Some("shot.png"));
        assert_eq!(items[0].caption.as_deref(), Some("Read"));
    }

    #[test]
    fn viewer_steps_and_wraps_its_gallery() {
        let s = AppState::live();
        let items = vec![
            MediaItem::new(IMAGE_SHA, Some("a.png".into()), None, None, None).unwrap(),
            MediaItem::new(
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                None,
                None,
                None,
                None,
            )
            .unwrap(),
        ];
        s.open_media_viewer(items, 0);
        assert_eq!(s.media_viewer(None).expect("open").index, 0);
        s.step_media_viewer(-1);
        assert_eq!(s.media_viewer(None).expect("open").index, 1);
        s.step_media_viewer(1);
        assert_eq!(s.media_viewer(None).expect("open").index, 0);
        s.close_media_viewer();
        assert!(s.media_viewer(None).is_none());
    }
}
