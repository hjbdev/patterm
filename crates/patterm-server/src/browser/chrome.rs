//! Chrome for Testing is published under Google's Chrome terms, so Patterm
//! downloads it from Google on first use instead of shipping it. The
//! download is checked against the MD5 Google's storage reports for it and
//! extracted beside a marker written last, so an interrupted install never
//! looks installed.

use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use md5::Digest as _;
use patterm_protocol::browser::ChromeInstallState;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;

use crate::outbound_http::OutboundHttp;

pub const CHROME_VERSIONS_URL: &str = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
const MARKER: &str = "installed.json";
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledChrome {
    pub version: String,
    pub executable: PathBuf,
}

/// Chrome for Testing's name for this machine, or `None` where none is built.
pub fn chrome_platform(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("linux64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("macos", "aarch64") => Some("mac-arm64"),
        ("macos", _) => Some("mac-x64"),
        ("windows", "x86_64") => Some("win64"),
        ("windows", "x86") => Some("win32"),
        _ => None,
    }
}

/// Where the executable sits inside the extracted archive.
pub fn chrome_executable(directory: &Path, platform: &str) -> PathBuf {
    let folder = directory.join(format!("chrome-{platform}"));
    if platform.starts_with("mac") {
        folder.join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")
    } else if platform.starts_with("win") {
        folder.join("chrome.exe")
    } else {
        folder.join("chrome")
    }
}

fn is_version(version: &str) -> bool {
    !version.is_empty()
        && version
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
}

struct InstallSpec<'a> {
    url: &'a str,
    version: &'a str,
    platform: &'a str,
    archive: &'a Path,
    staging: &'a Path,
    target: &'a Path,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Marker {
    version: String,
    platform: String,
    #[serde(default)]
    installed_at: Option<String>,
}

#[derive(Debug)]
pub struct ChromeInstaller {
    directory: PathBuf,
    versions_url: String,
    platform: Option<&'static str>,
    current: Mutex<ChromeInstallState>,
    /// Concurrent callers share one download: the second waits, then finds
    /// it installed.
    running: tokio::sync::Mutex<()>,
}

impl ChromeInstaller {
    pub fn new(directory: PathBuf) -> Self {
        Self::with_source(
            directory,
            CHROME_VERSIONS_URL,
            chrome_platform(std::env::consts::OS, std::env::consts::ARCH),
        )
    }

    pub fn with_source(
        directory: PathBuf,
        versions_url: &str,
        platform: Option<&'static str>,
    ) -> Self {
        let installer = Self {
            directory,
            versions_url: versions_url.to_owned(),
            platform,
            current: Mutex::new(ChromeInstallState::Absent),
            running: tokio::sync::Mutex::new(()),
        };
        if let Some(installed) = installer.installed() {
            installer.set(ChromeInstallState::Installed {
                version: installed.version,
            });
        }
        installer
    }

    pub fn state(&self) -> ChromeInstallState {
        self.current
            .lock()
            .map_or(ChromeInstallState::Absent, |state| state.clone())
    }

    fn set(&self, state: ChromeInstallState) {
        if let Ok(mut current) = self.current.lock() {
            *current = state;
        }
    }

    /// The installed Chrome, if the marker and executable are both there.
    pub fn installed(&self) -> Option<InstalledChrome> {
        let platform = self.platform?;
        let marker: Marker =
            serde_json::from_slice(&std::fs::read(self.directory.join(MARKER)).ok()?).ok()?;
        if !is_version(&marker.version) || marker.platform != platform {
            return None;
        }
        let executable = chrome_executable(&self.directory.join(&marker.version), platform);
        executable.exists().then_some(InstalledChrome {
            version: marker.version,
            executable,
        })
    }

    /// The installed Chrome, downloading it first if needed. `changed` runs
    /// as the download progresses.
    pub async fn ensure(
        &self,
        http: &OutboundHttp,
        changed: &(dyn Fn() + Send + Sync),
    ) -> Result<InstalledChrome, String> {
        if let Some(installed) = self.installed() {
            return Ok(installed);
        }
        let _running = self.running.lock().await;
        if let Some(installed) = self.installed() {
            return Ok(installed);
        }
        match self.download(http, changed).await {
            Ok(chrome) => {
                self.set(ChromeInstallState::Installed {
                    version: chrome.version.clone(),
                });
                changed();
                Ok(chrome)
            }
            Err(error) => {
                self.set(ChromeInstallState::Error {
                    error: error.clone(),
                });
                changed();
                Err(error)
            }
        }
    }

    async fn download(
        &self,
        http: &OutboundHttp,
        changed: &(dyn Fn() + Send + Sync),
    ) -> Result<InstalledChrome, String> {
        #[derive(Deserialize)]
        struct Versions {
            channels: Option<Channels>,
        }
        #[derive(Deserialize)]
        struct Channels {
            #[serde(rename = "Stable")]
            stable: Option<Channel>,
        }
        #[derive(Deserialize)]
        struct Channel {
            version: Option<String>,
            downloads: Option<Downloads>,
        }
        #[derive(Deserialize)]
        struct Downloads {
            chrome: Option<Vec<Download>>,
        }
        #[derive(Deserialize)]
        struct Download {
            platform: String,
            url: String,
        }
        let Some(platform) = self.platform else {
            return Err(format!(
                "Chrome for Testing is not available for {} {}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ));
        };
        let versions = http
            .get(&self.versions_url)
            .total_timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if !versions.successful() {
            return Err(format!(
                "Could not read Chrome versions: HTTP {}",
                versions.status().as_u16()
            ));
        }
        let stable = versions
            .json::<Versions>()
            .ok()
            .and_then(|versions| versions.channels?.stable);
        let url = stable
            .as_ref()
            .and_then(|stable| stable.downloads.as_ref()?.chrome.as_ref())
            .and_then(|downloads| {
                downloads
                    .iter()
                    .find(|download| download.platform == platform)
            })
            .map(|download| download.url.clone());
        let (Some(version), Some(url)) = (
            stable
                .and_then(|stable| stable.version)
                .filter(|version| is_version(version)),
            url,
        ) else {
            return Err(format!(
                "No stable Chrome for Testing download for {platform}"
            ));
        };

        tokio::fs::create_dir_all(&self.directory)
            .await
            .map_err(|error| error.to_string())?;
        let archive = self.directory.join(format!("chrome-{version}.zip.partial"));
        let target = self.directory.join(&version);
        let staging = self.directory.join(format!("{version}.partial"));
        let installed = self
            .fetch_and_install(
                http,
                &InstallSpec {
                    url: &url,
                    version: &version,
                    platform,
                    archive: &archive,
                    staging: &staging,
                    target: &target,
                },
                changed,
            )
            .await;
        let _ = tokio::fs::remove_file(&archive).await;
        let _ = tokio::fs::remove_dir_all(&staging).await;
        installed
    }

    async fn fetch_and_install(
        &self,
        http: &OutboundHttp,
        spec: &InstallSpec<'_>,
        changed: &(dyn Fn() + Send + Sync),
    ) -> Result<InstalledChrome, String> {
        let InstallSpec {
            url,
            version,
            platform,
            archive,
            staging,
            target,
        } = *spec;
        let response = http
            .get(url)
            .stream()
            .await
            .map_err(|error| error.to_string())?;
        if !response.successful() {
            return Err(format!(
                "Chrome download failed with HTTP {}",
                response.status().as_u16()
            ));
        }
        let total: u64 = response
            .header("content-length")
            .and_then(|length| length.parse().ok())
            .unwrap_or(0);
        let expected_md5 = google_md5(response.headers());
        let mut hash = md5::Md5::new();
        let mut file = tokio::fs::File::create(archive)
            .await
            .map_err(|error| error.to_string())?;
        let mut received = 0u64;
        let mut reported = Instant::now();
        self.set(ChromeInstallState::Downloading {
            version: version.to_owned(),
            received_bytes: 0,
            total_bytes: total,
        });
        changed();
        let mut chunks = response.chunks();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|error| error.to_string())?;
            received += chunk.len() as u64;
            hash.update(&chunk);
            file.write_all(&chunk)
                .await
                .map_err(|error| error.to_string())?;
            if reported.elapsed() >= PROGRESS_INTERVAL {
                reported = Instant::now();
                self.set(ChromeInstallState::Downloading {
                    version: version.to_owned(),
                    received_bytes: received,
                    total_bytes: total,
                });
                changed();
            }
        }
        file.flush().await.map_err(|error| error.to_string())?;
        drop(file);
        if total != 0 && received != total {
            return Err(format!(
                "The Chrome download stopped at {received} of {total} bytes"
            ));
        }
        if let Some(expected) = expected_md5 {
            use base64::Engine as _;
            if base64::engine::general_purpose::STANDARD.encode(hash.finalize()) != expected {
                return Err("The Chrome download does not match its published MD5".to_owned());
            }
        }
        self.set(ChromeInstallState::Extracting {
            version: version.to_owned(),
        });
        changed();
        let _ = tokio::fs::remove_dir_all(staging).await;
        let (from, into) = (archive.to_path_buf(), staging.to_path_buf());
        tokio::task::spawn_blocking(move || extract_zip(&from, &into))
            .await
            .map_err(|error| error.to_string())??;
        let _ = tokio::fs::remove_dir_all(target).await;
        tokio::fs::rename(staging, target)
            .await
            .map_err(|error| error.to_string())?;
        let executable = chrome_executable(target, platform);
        if !is_executable(&executable) {
            return Err(format!("{} is not executable", executable.display()));
        }
        // A torn marker fails to parse and reads as not installed.
        let marker = serde_json::to_vec(&Marker {
            version: version.to_owned(),
            platform: platform.to_owned(),
            installed_at: Some(crate::time::now_iso()),
        })
        .map_err(|error| error.to_string())?;
        tokio::fs::write(self.directory.join(MARKER), marker)
            .await
            .map_err(|error| error.to_string())?;
        self.remove_other_versions(version).await;
        Ok(InstalledChrome {
            version: version.to_owned(),
            executable,
        })
    }

    async fn remove_other_versions(&self, keep: &str) {
        let Ok(mut entries) = tokio::fs::read_dir(&self.directory).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != keep
                && is_version(&name)
                && entry.file_type().await.is_ok_and(|kind| kind.is_dir())
            {
                let _ = tokio::fs::remove_dir_all(entry.path()).await;
            }
        }
    }
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Google's storage reports `x-goog-hash: crc32c=…, md5=…`, sometimes as
/// separate headers.
fn google_md5(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get_all("x-goog-hash")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split([',', ' ']))
        .find_map(|part| part.trim().strip_prefix("md5="))
        .filter(|md5| {
            !md5.is_empty()
                && md5
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
        })
        .map(str::to_owned)
}

/// Extracts a zip, keeping executable bits and the symbolic links macOS app
/// bundles use, and refusing anything that would land outside `destination`.
/// A link may only point down from its own folder, as Chrome's do: no
/// absolute target and no `..`, so no chain of links can climb out. Links
/// are checked as they are read and made last, so no file is written
/// through one.
pub fn extract_zip(archive: &Path, destination: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let text = |error: &dyn std::fmt::Display| error.to_string();
    std::fs::create_dir_all(destination).map_err(|error| text(&error))?;
    let root = std::fs::canonicalize(destination).map_err(|error| text(&error))?;
    let file = std::fs::File::open(archive).map_err(|error| text(&error))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|error| text(&error))?;
    let mut links = Vec::new();
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(|error| text(&error))?;
        let name = entry.name().map_err(|error| text(&error))?.into_owned();
        let Some(target) = within(&root, &name) else {
            return Err(format!("Archive entry escapes its folder: {name}"));
        };
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| text(&error))?;
            continue;
        }
        let mode = entry.unix_mode().unwrap_or(0);
        if mode & 0o170_000 == 0o120_000 {
            let mut link = String::new();
            entry
                .read_to_string(&mut link)
                .map_err(|error| text(&error))?;
            if !points_down(&link) {
                return Err(format!("Archive link leaves its folder: {name}"));
            }
            links.push((name, target, link));
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| text(&error))?;
        }
        let mut out = std::fs::File::create(&target).map_err(|error| text(&error))?;
        std::io::copy(&mut entry, &mut out).map_err(|error| text(&error))?;
        let permissions = match mode & 0o777 {
            0 => 0o644,
            bits => bits,
        };
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(permissions))
            .map_err(|error| text(&error))?;
    }
    for (name, target, link) in links {
        let parent = target
            .parent()
            .ok_or_else(|| format!("Archive link escapes its folder: {name}"))?;
        std::fs::create_dir_all(parent).map_err(|error| text(&error))?;
        let real = std::fs::canonicalize(parent).map_err(|error| text(&error))?;
        if !real.starts_with(&root) {
            return Err(format!("Archive link escapes its folder: {name}"));
        }
        std::os::unix::fs::symlink(&link, &target).map_err(|error| text(&error))?;
    }
    Ok(())
}

/// `name` resolved under `root`, if it stays there.
fn within(root: &Path, name: &str) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for component in Path::new(name).components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !path.pop() || !path.starts_with(root) {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    path.starts_with(root).then_some(path)
}

/// A relative link target that only descends from the link's own folder.
fn points_down(link: &str) -> bool {
    let drive =
        link.len() >= 2 && link.as_bytes()[1] == b':' && link.as_bytes()[0].is_ascii_alphabetic();
    !link.is_empty()
        && !link.starts_with('/')
        && !link.starts_with('\\')
        && !drive
        && !link.split(['/', '\\']).any(|part| part == "..")
}
