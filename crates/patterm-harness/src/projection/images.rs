//! Temporary, content-addressed copies of the images transcripts show: user
//! uploads and images tools returned. Rows carry an [`ImageRef`], so base64
//! never travels in rows or events, and images are served by hash, never by
//! path. The same screenshot read twice is stored once.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use super::ImageRef;

pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const MAX_STORED_BYTES: u64 = 256 * 1024 * 1024;
const RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
// Pruning walks the directory, so it runs on the first store and then every
// so often.
const PRUNE_EVERY: u64 = 50;
const FILE_CACHE: usize = 200;

#[derive(Debug)]
pub struct ImageStore {
    directory: PathBuf,
    stored: u64,
    // Snapshots re-project the same viewed file; an unchanged one isn't read
    // and hashed again.
    files: HashMap<String, ImageRef>,
    order: VecDeque<String>,
}

impl ImageStore {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            stored: 0,
            files: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn from_base64(&mut self, data: &str, name: Option<&str>) -> Option<ImageRef> {
        if data.is_empty() || data.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
            return None;
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()?;
        self.from_bytes(&bytes, name)
    }

    pub fn from_data_url(&mut self, url: &str, name: Option<&str>) -> Option<ImageRef> {
        let rest = url.strip_prefix("data:")?;
        let (header, data) = rest.split_once(',')?;
        if !header.ends_with(";base64") || header.contains(',') {
            return None;
        }
        self.from_base64(data, name)
    }

    pub fn from_file(&mut self, path: &Path, name: Option<&str>) -> Option<ImageRef> {
        let metadata = fs::metadata(path).ok()?;
        if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES as u64 {
            return None;
        }
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |elapsed| elapsed.as_nanos());
        let key = format!(
            "{}\0{}\0{modified}\0{}",
            path.display(),
            metadata.len(),
            name.unwrap_or_default()
        );
        if let Some(cached) = self.files.get(&key)
            && self.path(cached).is_some_and(|stored| stored.exists())
        {
            return Some(cached.clone());
        }
        let bytes = fs::read(path).ok()?;
        let label = name.map(str::to_owned).or_else(|| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
        let image = self.from_bytes(&bytes, label.as_deref())?;
        self.files.insert(key.clone(), image.clone());
        self.order.push_back(key);
        if self.order.len() > FILE_CACHE
            && let Some(oldest) = self.order.pop_front()
        {
            self.files.remove(&oldest);
        }
        Some(image)
    }

    pub fn from_bytes(&mut self, bytes: &[u8], name: Option<&str>) -> Option<ImageRef> {
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
            return None;
        }
        let mime = image_mime(bytes)?;
        let sha256 = hex(&Sha256::digest(bytes));
        let image = ImageRef {
            sha256,
            mime: mime.to_owned(),
            size: bytes.len() as u64,
            name: name.and_then(label),
            width: None,
            height: None,
        };
        let path = self.path(&image)?;
        self.store(&path, bytes).ok()?;
        Some(image)
    }

    /// The stored image with this hash, checked again so a replaced file
    /// can't be served as something else.
    pub fn read(&self, sha256: &str) -> Option<(&'static str, Vec<u8>)> {
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        EXTENSIONS.iter().find_map(|(mime, extension)| {
            let bytes = fs::read(self.directory.join(format!("{sha256}.{extension}"))).ok()?;
            (image_mime(&bytes) == Some(mime)).then_some((*mime, bytes))
        })
    }

    fn path(&self, image: &ImageRef) -> Option<PathBuf> {
        let (_, extension) = EXTENSIONS.iter().find(|(mime, _)| *mime == image.mime)?;
        Some(self.directory.join(format!("{}.{extension}", image.sha256)))
    }

    fn store(&mut self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&self.directory)?;
        // A repeat keeps the existing copy fresh for retention.
        let refreshed = fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(SystemTime::now()));
        if refreshed.is_err() {
            let mut options = fs::File::options();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(path)?.write_all(bytes)?;
        }
        if self.stored.is_multiple_of(PRUNE_EVERY) {
            self.prune(SystemTime::now());
        }
        self.stored += 1;
        Ok(())
    }

    /// Removes images past retention, then the oldest until the rest fit.
    fn prune(&self, now: SystemTime) {
        let Ok(entries) = fs::read_dir(&self.directory) else {
            return;
        };
        let mut kept = Vec::new();
        let mut total = 0;
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let modified = metadata.modified().unwrap_or(now);
            if now.duration_since(modified).unwrap_or_default() > RETENTION {
                let _ = fs::remove_file(entry.path());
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
            let _ = fs::remove_file(path);
            total -= size;
        }
    }
}

const EXTENSIONS: [(&str, &str); 4] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
];

/// The image type its first bytes say, as the upload service sniffs it.
pub fn image_mime(bytes: &[u8]) -> Option<&'static str> {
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

// A file name without control characters or directories, at most 255
// characters.
fn label(name: &str) -> Option<String> {
    let clean: String = name.chars().filter(|c| !c.is_control()).collect();
    let base = clean.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    let label: String = base.chars().take(255).collect();
    (!label.is_empty()).then_some(label)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
