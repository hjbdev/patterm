//! Updates for release installs: a check of the signed release manifest
//! shortly after start and every few hours, and the release installer for a
//! version the owner confirmed. A copy built from source never checks; it
//! updates with git.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering as Atomic};
use std::time::Duration;

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::updates::{
    LatestRelease, UpdateApplied, UpdateChannel, UpdateSettings, UpdateSettingsChange, UpdateState,
    UpdateStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::sync::watch;

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::outbound_http::OutboundHttp;
use crate::settings::{self, Setting};
use crate::time::now_iso;

pub const RELEASE_REPO: &str = "hjbdev/patterm";
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
const ANNOUNCED_VERSIONS: usize = 20;
const WATCH_INTERVAL: Duration = Duration::from_secs(2);
/// A release package is far smaller than this; the bound also keeps a hostile
/// response from filling memory before it is verified.
const MAX_PACKAGE_BYTES: usize = 1 << 30;
/// Server variables the Linux installer reads, passed to its transient unit.
const SERVER_INSTALLER_ENV: [&str; 5] = [
    "PATTERM_HOME",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "PATTERM_PORT",
    "PATTERM_RELEASE_URL",
];
const RESTART_DETAIL: &str = "The server restarts to install the update. Agents and commands keep running, and browsers reconnect.";

impl Setting for UpdateSettings {
    const KEY: &'static str = "updates.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Updates];
}

/// What the updater remembers between launches: the releases it announced,
/// and an update handed to an installer, which the next launch confirms.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRecord {
    #[serde(default)]
    pub notified_versions: Vec<String>,
    #[serde(default)]
    pub pending: Option<PendingUpdate>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingUpdate {
    pub version: String,
    pub from: String,
    pub started_at: String,
    pub log: String,
}

impl Setting for UpdateRecord {
    const KEY: &'static str = "updates.record.v1";
    const CHANGES: &'static [ChangeTopic] = &[];
}

/// A release package, recognised by the `BUILD` file and signing key the
/// release scripts put in it. Source checkouts have neither.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInstall {
    pub platform: &'static str,
    pub arch: String,
    pub root: PathBuf,
    pub version: String,
    pub public_key: String,
}

/// This machine's release install at `root`, if it is one.
pub fn detect(root: &Path) -> Option<ReleaseInstall> {
    detect_for(
        root,
        std::env::consts::OS,
        node_arch(std::env::consts::ARCH),
    )
}

pub fn detect_for(root: &Path, os: &str, arch: &str) -> Option<ReleaseInstall> {
    let platform = match os {
        "linux" => "linux",
        "macos" => "macos",
        "windows" => "windows",
        _ => return None,
    };
    let build = std::fs::read_to_string(root.join("BUILD")).ok()?;
    let version = build
        .lines()
        .find_map(|line| line.strip_prefix("version="))?
        .trim()
        .to_owned();
    // The .pub file's last line is the key; the first is a comment.
    let key = std::fs::read_to_string(root.join("scripts/minisign.pub")).ok()?;
    let public_key = key.trim().lines().last()?.trim().to_owned();
    if !is_version(&version) || public_key.is_empty() {
        return None;
    }
    Some(ReleaseInstall {
        platform,
        arch: arch.to_owned(),
        root: root.to_path_buf(),
        version,
        public_key,
    })
}

/// Architectures as Node names them, which release packages use.
fn node_arch(arch: &str) -> &str {
    match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

/// `1.2.3` or `1.2.3-pre.1`.
pub fn is_version(version: &str) -> bool {
    let (core, pre) = split_version(version);
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && pre.is_none_or(|pre| {
            !pre.is_empty()
                && pre
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
        })
}

/// Semantic version precedence, including numeric prerelease identifiers,
/// as the installers' `version_lt` orders them.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    let (left_core, left_pre) = split_version(left);
    let (right_core, right_pre) = split_version(right);
    let core = compare_identifiers(left_core, right_core);
    if core != Ordering::Equal {
        return core;
    }
    match (left_pre, right_pre) {
        (left, right) if left == right => Ordering::Equal,
        (None, _) => Ordering::Greater,
        (_, None) => Ordering::Less,
        (Some(left), Some(right)) => compare_identifiers(left, right),
    }
}

fn split_version(version: &str) -> (&str, Option<&str>) {
    match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    }
}

fn compare_identifiers(left: &str, right: &str) -> Ordering {
    let a: Vec<&str> = left.split('.').collect();
    let b: Vec<&str> = right.split('.').collect();
    for (x, y) in a.iter().zip(&b) {
        if x == y {
            continue;
        }
        let numeric =
            |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
        return match (numeric(x), numeric(y)) {
            // As JavaScript's `Number` compares them.
            (true, true) => {
                let (x, y) = (
                    x.parse::<f64>().unwrap_or(0.0),
                    y.parse::<f64>().unwrap_or(0.0),
                );
                if x < y {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => x.cmp(y),
        };
    }
    a.len().cmp(&b.len())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseManifest {
    pub version: String,
    pub prerelease: bool,
    pub published_at: String,
    pub packages: BTreeMap<String, Package>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub file: String,
    pub sha256: String,
}

/// A verified manifest kept with the bytes and signature that were checked,
/// so applying it can verify the package against the same signed text.
#[derive(Clone, Debug)]
pub struct SignedRelease {
    pub manifest: ReleaseManifest,
    body: Vec<u8>,
    signature: String,
    /// The release asset directory the manifest came from.
    base: String,
}

/// Server-staged copies of a verified package and the signed manifest that
/// approved it. The installer consumes these exact bytes, never a re-fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedRelease {
    pub version: String,
    pub sha256: String,
    pub package: PathBuf,
    pub manifest: PathBuf,
    pub signature: PathBuf,
}

/// Checks the manifest's minisign signature, and that the release workflow
/// signed it for the version it names, then reads its packages.
pub fn parse_manifest(
    public_key: &str,
    body: &[u8],
    signature: &str,
    expected_version: Option<&str>,
) -> Result<ReleaseManifest, String> {
    use minisign_verify::{Error, PublicKey, Signature};
    let key = PublicKey::from_base64(public_key.trim())
        .map_err(|_| "Malformed minisign public key".to_owned())?;
    let signature =
        Signature::decode(signature).map_err(|_| "Malformed minisign signature".to_owned())?;
    key.verify(body, &signature, true)
        .map_err(|error| match error {
            Error::UnexpectedKeyId => "The signature was made with a different key".to_owned(),
            Error::UnsupportedAlgorithm | Error::UnexpectedAlgorithm => {
                "Unsupported minisign signature algorithm".to_owned()
            }
            _ => "Signature verification failed".to_owned(),
        })?;
    let malformed = || "the release manifest is malformed".to_owned();
    let raw: serde_json::Map<String, Value> =
        serde_json::from_slice(body).map_err(|_| malformed())?;
    let text = |key: &str| raw.get(key).and_then(Value::as_str);
    let (Some(version), Some(prerelease), Some(_), Some(published_at)) = (
        text("version"),
        raw.get("prerelease").and_then(Value::as_bool),
        text("commit"),
        text("published_at"),
    ) else {
        return Err(malformed());
    };
    if !is_version(version) {
        return Err(malformed());
    }
    if signature.trusted_comment() != format!("patterm {version}") {
        return Err("The release signature names a different version".to_owned());
    }
    if let Some(expected) = expected_version
        && version != expected
    {
        return Err(format!("The manifest is for {version}, not {expected}"));
    }
    let packages = raw
        .iter()
        .filter(|(key, _)| is_package_key(key))
        .filter_map(|(key, value)| {
            let sha256 = text(&format!("{key}-sha256"))?;
            let hex = sha256.len() == 64
                && sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
            Some((
                key.clone(),
                Package {
                    file: value.as_str()?.to_owned(),
                    sha256: hex.then(|| sha256.to_owned())?,
                },
            ))
        })
        .collect();
    Ok(ReleaseManifest {
        version: version.to_owned(),
        prerelease,
        published_at: published_at.to_owned(),
        packages,
    })
}

/// `linux-x64`, `macos-arm64` and the like.
fn is_package_key(key: &str) -> bool {
    let Some((platform, arch)) = key.split_once('-') else {
        return false;
    };
    matches!(platform, "linux" | "macos" | "windows")
        && !arch.is_empty()
        && arch
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// A locally verified release package. `archive` is the exact byte sequence
/// that was hashed and checked; the installer must keep and consume this
/// value rather than reopening the path it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedRelease {
    pub version: String,
    pub platform: String,
    pub arch: String,
    pub file: String,
    pub sha256: String,
    pub archive: Vec<u8>,
}

/// The already-read inputs to [`verify_local_release`].
#[derive(Clone, Debug)]
pub struct LocalRelease<'a> {
    pub manifest: &'a [u8],
    pub signature: &'a str,
    /// The owner-approved SHA-256, fixed independently of the candidate
    /// manifest.
    pub approved_sha256: &'a str,
    pub archive_name: &'a str,
    pub archive: Vec<u8>,
    pub expected_version: &'a str,
    pub platform: &'a str,
    pub arch: &'a str,
}

/// The signed package metadata, checked before any archive bytes are read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedManifest {
    pub version: String,
    pub platform: String,
    pub arch: String,
    pub file: String,
    pub sha256: String,
}

/// Verifies the small manifest/signature/approval tuple without reading an
/// archive. The owner-approved digest must equal the signed package digest
/// and the package name must be the canonical version/platform/arch name.
pub fn verify_signed_manifest(
    public_key: &str,
    manifest: &[u8],
    signature: &str,
    expected_version: &str,
    approved_sha256: &str,
    platform: &str,
    arch: &str,
) -> Result<VerifiedManifest, String> {
    let manifest = parse_manifest(public_key, manifest, signature, Some(expected_version))?;
    let key = format!("{platform}-{arch}");
    let package = manifest
        .packages
        .get(&key)
        .ok_or_else(|| format!("The release has no {key} package"))?;
    let file = canonical_package(expected_version, platform, arch)?;
    if package.file != file {
        return Err(format!(
            "The signed {key} package {} is not the canonical {file}",
            package.file
        ));
    }
    if !is_sha256(approved_sha256) {
        return Err("the approved SHA-256 is malformed".to_owned());
    }
    if package.sha256 != approved_sha256 {
        return Err("The signed package digest does not match the approved SHA-256".to_owned());
    }
    Ok(VerifiedManifest {
        version: manifest.version,
        platform: platform.to_owned(),
        arch: arch.to_owned(),
        file,
        sha256: package.sha256.clone(),
    })
}

/// Verifies a locally read manifest, signature and archive without fetching
/// anything. The inputs are already in memory, so a replaced or re-fetched
/// file cannot change them between checks. The archive's basename must be
/// the canonical platform/arch name, its signed digest must equal the
/// independently approved digest, and the bytes must hash to that digest.
/// Returns the verified archive bytes for the installer to consume from
/// memory or a private copy, never by reopening the source path.
pub fn verify_local_release(
    public_key: &str,
    release: LocalRelease<'_>,
) -> Result<VerifiedRelease, String> {
    let LocalRelease {
        manifest,
        signature,
        approved_sha256,
        archive_name,
        archive,
        expected_version,
        platform,
        arch,
    } = release;
    let manifest = verify_signed_manifest(
        public_key,
        manifest,
        signature,
        expected_version,
        approved_sha256,
        platform,
        arch,
    )?;
    if manifest.file != archive_name {
        return Err(format!(
            "The archive {archive_name} is not the signed {}-{} package {}",
            platform, arch, manifest.file
        ));
    }
    let digest = hex::encode(Sha256::digest(&archive));
    if digest != manifest.sha256 {
        return Err("The archive's SHA-256 does not match the approved release digest".to_owned());
    }
    Ok(VerifiedRelease {
        version: manifest.version,
        platform: manifest.platform,
        arch: manifest.arch,
        file: manifest.file,
        sha256: manifest.sha256,
        archive,
    })
}

fn canonical_package(version: &str, platform: &str, arch: &str) -> Result<String, String> {
    let extension = match platform {
        "linux" => "tar.gz",
        "macos" | "windows" => "zip",
        _ => return Err(format!("unsupported platform {platform}")),
    };
    if arch.is_empty()
        || !arch
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    {
        return Err(format!("invalid architecture {arch}"));
    }
    Ok(format!("patterm-{version}-{platform}-{arch}.{extension}"))
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// How the server runs the release installer: in its own transient systemd
/// unit, outside the service's control group, which the installer stops and
/// starts again. The unit outlives a failure, so its result can be read, and
/// is unloaded once it succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallerPlan {
    pub command: String,
    pub args: Vec<String>,
    pub log: String,
    pub unit: String,
    /// The installer, which the release package must contain.
    pub installer: PathBuf,
}

/// `supervised` is whether systemd runs this server, which the installer
/// restarts; `env` reads the variables passed on to the installer.
pub fn installer_plan(
    install: &ReleaseInstall,
    staged: &StagedRelease,
    supervised: bool,
    env: &dyn Fn(&str) -> Option<String>,
    unit: &str,
) -> Result<InstallerPlan, String> {
    if install.platform != "linux" {
        return Err("Update this server with its installer.".to_owned());
    }
    if !supervised {
        return Err(
            "This server is not running as the patterm service. Update it with install.sh --update."
                .to_owned(),
        );
    }
    let Some(home) = versions_home(&install.root) else {
        return Err("This server was not installed by the release installer.".to_owned());
    };
    let installer = install.root.join("scripts/install-release.sh");
    let mut variables: BTreeMap<&str, String> = SERVER_INSTALLER_ENV
        .iter()
        .filter_map(|name| Some((*name, env(name).filter(|value| !value.is_empty())?)))
        .collect();
    variables.insert("PATTERM_HOME", home.to_string_lossy().into_owned());
    let mut args = vec![
        "--user".to_owned(),
        "--quiet".to_owned(),
        format!("--unit={unit}"),
    ];
    args.extend(
        SERVER_INSTALLER_ENV
            .iter()
            .filter_map(|name| Some(format!("--setenv={name}={}", variables.get(name)?))),
    );
    args.extend([
        installer.to_string_lossy().into_owned(),
        "--version".to_owned(),
        staged.version.clone(),
        "--update".to_owned(),
        "--sha256".to_owned(),
        staged.sha256.clone(),
        "--package".to_owned(),
        staged.package.to_string_lossy().into_owned(),
        "--manifest".to_owned(),
        staged.manifest.to_string_lossy().into_owned(),
        "--signature".to_owned(),
        staged.signature.to_string_lossy().into_owned(),
    ]);
    Ok(InstallerPlan {
        command: "systemd-run".to_owned(),
        args,
        log: format!("journalctl --user -u {unit}"),
        unit: unit.to_owned(),
        installer,
    })
}

/// Release installers keep each version in `<home>/versions/<version>`.
fn versions_home(root: &Path) -> Option<PathBuf> {
    let parent = root.parent()?;
    (parent.file_name()? == "versions").then(|| parent.parent().map(Path::to_path_buf))?
}

#[derive(Debug, Default)]
struct Inner {
    status: UpdateStatus,
    checked_at: Option<String>,
    error: Option<String>,
    manifest: Option<SignedRelease>,
    /// Bumped when the channel changes, so a check begun on the old channel
    /// cannot publish its result.
    generation: u64,
}

#[derive(Debug)]
pub struct Updates {
    install: Option<ReleaseInstall>,
    supervised: bool,
    data_dir: PathBuf,
    releases_url: String,
    api_url: String,
    inner: Mutex<Inner>,
    /// One check at a time.
    checking: tokio::sync::Mutex<()>,
    /// One install at a time, from the check through verification.
    applying: tokio::sync::Mutex<()>,
    /// Checks finished, so a caller that waited on one uses its result.
    checks: AtomicU64,
    stop: watch::Sender<bool>,
}

impl Updates {
    pub fn new(install: Option<ReleaseInstall>, supervised: bool, data_dir: &Path) -> Self {
        Self::with_urls(
            install,
            supervised,
            data_dir,
            &format!("https://github.com/{RELEASE_REPO}/releases"),
            &format!("https://api.github.com/repos/{RELEASE_REPO}/releases"),
        )
    }

    pub fn with_urls(
        install: Option<ReleaseInstall>,
        supervised: bool,
        data_dir: &Path,
        releases_url: &str,
        api_url: &str,
    ) -> Self {
        Self {
            install,
            supervised,
            data_dir: data_dir.to_path_buf(),
            releases_url: releases_url.trim_end_matches('/').to_owned(),
            api_url: api_url.to_owned(),
            inner: Mutex::default(),
            checking: tokio::sync::Mutex::new(()),
            applying: tokio::sync::Mutex::new(()),
            checks: AtomicU64::new(0),
            stop: watch::channel(false).0,
        }
    }

    fn lock(&self) -> AppResult<std::sync::MutexGuard<'_, Inner>> {
        self.inner
            .lock()
            .map_err(|_| AppError::msg("the update state lock was poisoned"))
    }

    /// An installer runs after this process stops, so the next launch learns
    /// whether it worked.
    pub async fn confirm_pending(&self, db: &Database) -> AppResult<()> {
        let Some(install) = &self.install else {
            return Ok(());
        };
        let mut record = settings::read::<UpdateRecord>(db).await?;
        let Some(pending) = record.pending.take() else {
            return Ok(());
        };
        settings::store(db, UpdateRecord::KEY, &serde_json::to_string(&record)?).await?;
        if compare_versions(&install.version, &pending.version) != Ordering::Less {
            return Ok(());
        }
        let mut inner = self.lock()?;
        inner.status = UpdateStatus::Error;
        inner.error = Some(format!(
            "Patterm {} was not installed.{}",
            pending.version,
            if pending.log.is_empty() {
                String::new()
            } else {
                format!(" See {}.", pending.log)
            }
        ));
        Ok(())
    }

    /// Checks shortly after start and then every few hours while automatic
    /// checks are on.
    pub async fn run(&self, app: &App) {
        if self.install.is_none() {
            return;
        }
        let mut stop = self.stop.subscribe();
        let mut delay = FIRST_CHECK_DELAY;
        loop {
            tokio::select! {
                _ = stop.wait_for(|stopped| *stopped) => return,
                () = tokio::time::sleep(delay) => {}
            }
            delay = CHECK_INTERVAL;
            if settings::read::<UpdateSettings>(&app.db)
                .await
                .is_ok_and(|settings| settings.auto_check)
                && let Err(error) = self.check(app).await
            {
                tracing::debug!(%error, "updates.check_failed");
            }
        }
    }

    pub fn stop(&self) {
        self.stop.send_replace(true);
    }

    pub async fn state(&self, db: &Database) -> AppResult<UpdateState> {
        let settings = settings::read::<UpdateSettings>(db).await?;
        let inner = self.lock()?;
        Ok(self.view(&inner, settings))
    }

    fn view(&self, inner: &Inner, settings: UpdateSettings) -> UpdateState {
        let manifest = matches!(
            inner.status,
            UpdateStatus::Available | UpdateStatus::Installing
        )
        .then_some(inner.manifest.as_ref())
        .flatten()
        .map(|signed| &signed.manifest);
        let latest = manifest.map(|manifest| {
            let package = self.package_for(manifest);
            LatestRelease {
                version: manifest.version.clone(),
                prerelease: manifest.prerelease,
                published_at: manifest.published_at.clone(),
                notes_url: format!("{}/tag/v{}", self.releases_url, manifest.version),
                sha256: package.map(|package| package.sha256.clone()),
            }
        });
        let apply_unavailable = match &self.install {
            None => Some(
                "This copy of Patterm was built from source, so it updates with git.".to_owned(),
            ),
            Some(install)
                if manifest.is_some_and(|manifest| self.package_for(manifest).is_none()) =>
            {
                Some(format!(
                    "This release has no package for {}-{}.",
                    install.platform, install.arch
                ))
            }
            Some(install) => installer_unavailable(install, self.supervised),
        };
        UpdateState {
            supported: self.install.is_some(),
            current_version: self.install.as_ref().map(|install| install.version.clone()),
            settings,
            status: inner.status,
            checked_at: inner.checked_at.clone(),
            error: inner.error.clone(),
            can_apply: latest.is_some()
                && inner.status == UpdateStatus::Available
                && apply_unavailable.is_none(),
            latest,
            apply_unavailable,
            requires_quit: false,
            restart_detail: RESTART_DETAIL.to_owned(),
        }
    }

    pub async fn update_settings(
        &self,
        app: &App,
        change: UpdateSettingsChange,
    ) -> AppResult<UpdateState> {
        // Merged where it's written, so a field another host or browser
        // changed meanwhile survives, and `before` is what was replaced.
        let (before, saved) =
            settings::modify::<UpdateSettings>(app, |stored| change.apply(stored)).await?;
        let check = {
            let mut inner = self.lock()?;
            // A changed channel makes the last result stale.
            if saved.channel != before.channel && inner.status != UpdateStatus::Installing {
                inner.generation += 1;
                inner.manifest = None;
                inner.status = UpdateStatus::Idle;
                saved.auto_check
            } else {
                saved.auto_check && !before.auto_check && inner.checked_at.is_none()
            }
        };
        if check {
            let app = app.clone();
            tokio::spawn(async move {
                if let Err(error) = app.updates.check(&app).await {
                    tracing::debug!(%error, "updates.check_failed");
                }
            });
        }
        self.state(&app.db).await
    }

    pub async fn check(&self, app: &App) -> AppResult<UpdateState> {
        if self.install.is_none() || self.lock()?.status == UpdateStatus::Installing {
            return self.state(&app.db).await;
        }
        let (finished, generation) = (self.checks.load(Atomic::SeqCst), self.lock()?.generation);
        let _checking = self.checking.lock().await;
        // A check on the same channel finished while this one waited.
        if self.checks.load(Atomic::SeqCst) != finished && self.lock()?.generation == generation {
            return self.state(&app.db).await;
        }
        let state = self.run_check(app).await;
        self.checks.fetch_add(1, Atomic::SeqCst);
        state
    }

    async fn run_check(&self, app: &App) -> AppResult<UpdateState> {
        let Some(install) = &self.install else {
            return self.state(&app.db).await;
        };
        let channel = settings::read::<UpdateSettings>(&app.db).await?.channel;
        let generation = {
            let mut inner = self.lock()?;
            // An install admitted since `check` looked owns the status.
            (inner.status != UpdateStatus::Installing).then(|| {
                inner.status = UpdateStatus::Checking;
                inner.generation
            })
        };
        let Some(generation) = generation else {
            return self.state(&app.db).await;
        };
        changed(app).await;
        let found = match channel {
            UpdateChannel::Prerelease => self.newest_manifest(&app.http, install).await,
            UpdateChannel::Stable => self
                .manifest_at(
                    &app.http,
                    install,
                    &format!("{}/latest/download", self.releases_url),
                    None,
                )
                .await
                .map(Some),
        };
        // `None` when the channel changed during the check.
        let announce = {
            let mut inner = self.lock()?;
            (inner.generation == generation && inner.status != UpdateStatus::Installing).then(
                || {
                    inner.checked_at = Some(now_iso());
                    match found {
                        Ok(manifest) => {
                            inner.error = None;
                            let newer = manifest.filter(|signed| {
                                compare_versions(&signed.manifest.version, &install.version)
                                    == Ordering::Greater
                                    && (channel == UpdateChannel::Prerelease
                                        || !signed.manifest.prerelease)
                            });
                            inner.status = if newer.is_some() {
                                UpdateStatus::Available
                            } else {
                                UpdateStatus::UpToDate
                            };
                            let version =
                                newer.as_ref().map(|signed| signed.manifest.version.clone());
                            inner.manifest = newer;
                            version
                        }
                        Err(error) => {
                            inner.status = UpdateStatus::Error;
                            inner.error = Some(format!("Could not check for updates: {error}"));
                            None
                        }
                    }
                },
            )
        };
        let Some(announce) = announce else {
            return self.state(&app.db).await;
        };
        if let Some(version) = announce {
            self.announce(app, version).await?;
        }
        changed(app).await;
        self.state(&app.db).await
    }

    /// GitHub's latest release skips prereleases, so this lists releases.
    async fn newest_manifest(
        &self,
        http: &OutboundHttp,
        install: &ReleaseInstall,
    ) -> Result<Option<SignedRelease>, String> {
        #[derive(Deserialize)]
        struct Release {
            tag_name: String,
            #[serde(default)]
            draft: Option<bool>,
        }
        let url = format!("{}?per_page=30", self.api_url);
        let body = request(http, &url, Some("application/vnd.github+json")).await?;
        let releases: Vec<Release> = serde_json::from_slice(&body)
            .map_err(|_| "the release manifest is malformed".to_owned())?;
        let newest = releases
            .iter()
            .filter(|release| release.draft != Some(true))
            .filter_map(|release| release.tag_name.strip_prefix('v'))
            .filter(|version| is_version(version))
            .max_by(|a, b| compare_versions(a, b));
        let Some(newest) = newest else {
            return Ok(None);
        };
        self.manifest_at(
            http,
            install,
            &format!("{}/download/v{newest}", self.releases_url),
            Some(newest),
        )
        .await
        .map(Some)
    }

    async fn manifest_at(
        &self,
        http: &OutboundHttp,
        install: &ReleaseInstall,
        base: &str,
        expected: Option<&str>,
    ) -> Result<SignedRelease, String> {
        let (manifest, signature) = (
            format!("{base}/manifest.json"),
            format!("{base}/manifest.json.minisig"),
        );
        let (body, signature) = tokio::try_join!(
            request(http, &manifest, None),
            request(http, &signature, None)
        )?;
        let signature = String::from_utf8_lossy(&signature).into_owned();
        let manifest = parse_manifest(&install.public_key, &body, &signature, expected)?;
        Ok(SignedRelease {
            manifest,
            body,
            signature,
            base: base.to_owned(),
        })
    }

    fn package_for<'m>(&self, manifest: &'m ReleaseManifest) -> Option<&'m Package> {
        let install = self.install.as_ref()?;
        let file = canonical_package(&manifest.version, install.platform, &install.arch).ok()?;
        manifest
            .packages
            .get(&format!("{}-{}", install.platform, install.arch))
            .filter(|package| package.file == file)
    }

    /// Each release is announced once, even across restarts and channel
    /// switches.
    async fn announce(&self, app: &App, version: String) -> AppResult<()> {
        let (before, _) = settings::modify::<UpdateRecord>(app, |stored| {
            let mut record = stored.clone();
            if !record.notified_versions.contains(&version) {
                record.notified_versions.push(version.clone());
                let excess = record
                    .notified_versions
                    .len()
                    .saturating_sub(ANNOUNCED_VERSIONS);
                record.notified_versions.drain(..excess);
            }
            record
        })
        .await?;
        if before.notified_versions.contains(&version) {
            return Ok(());
        }
        tracing::info!(%version, "updates.available");
        let can_apply = self.state(&app.db).await?.can_apply;
        events::dispatch(app, crate::events::UpdateAvailable { version, can_apply }).await;
        Ok(())
    }

    /// Installs `version` with the exact package digest the owner confirmed.
    /// A different release, or a reissued package with another digest, needs
    /// its own confirmation. The package is downloaded, verified against the
    /// signed manifest and that digest, and staged before the installer runs.
    pub async fn apply(&self, app: &App, version: &str, sha256: &str) -> AppResult<UpdateApplied> {
        let Some(install) = &self.install else {
            let state = self.state(&app.db).await?;
            return Err(AppError::refused(
                state.apply_unavailable.unwrap_or_default(),
            ));
        };
        // One apply at a time, from the fresh check through verification, so
        // two confirmations cannot both download or install.
        let _applying = self.applying.lock().await;
        if self.lock()?.status == UpdateStatus::Installing {
            return Err(AppError::refused(
                "An update is already being installed".to_owned(),
            ));
        }
        // Checked again, so a stale result never installs a release the
        // owner hasn't seen, or one that has since been replaced.
        let state = self.check(app).await?;
        let latest = self.lock()?.manifest.clone();
        let (UpdateStatus::Available, Some(signed)) = (state.status, latest) else {
            return Err(AppError::refused(
                state
                    .error
                    .unwrap_or_else(|| "No update is available".to_owned()),
            ));
        };
        if signed.manifest.version != version {
            return Err(AppError::refused(format!(
                "Patterm {} is now the latest release. Review it, then update again.",
                signed.manifest.version
            )));
        }
        if !state.can_apply {
            return Err(AppError::refused(
                state
                    .apply_unavailable
                    .unwrap_or_else(|| "This install cannot update itself".to_owned()),
            ));
        }
        let key = format!("{}-{}", install.platform, install.arch);
        let package = signed
            .manifest
            .packages
            .get(&key)
            .cloned()
            .ok_or_else(|| AppError::refused(format!("This release has no {key} package.")))?;
        if package.sha256 != sha256 {
            return Err(AppError::refused(format!(
                "The Patterm {version} package has changed. Review it, then update again."
            )));
        }
        let prepared = async {
            let archive = request_bounded(
                &app.http,
                &format!("{}/{}", signed.base, package.file),
                None,
                MAX_PACKAGE_BYTES,
            )
            .await?;
            let verified = verify_local_release(
                &install.public_key,
                LocalRelease {
                    manifest: &signed.body,
                    signature: &signed.signature,
                    approved_sha256: sha256,
                    archive_name: &package.file,
                    archive,
                    expected_version: version,
                    platform: install.platform,
                    arch: &install.arch,
                },
            )?;
            stage_verified(&self.data_dir, &verified, &signed)
        }
        .await;
        let staged = match prepared {
            Ok(staged) => staged,
            Err(error) => {
                {
                    let mut inner = self.lock()?;
                    inner.status = UpdateStatus::Error;
                    inner.error = Some(format!("Could not install Patterm {version}: {error}"));
                }
                changed(app).await;
                return Err(AppError::refused(format!(
                    "Could not install Patterm {version}: {error}"
                )));
            }
        };
        let unit = format!("patterm-update-{}", jiff::Timestamp::now().as_millisecond());
        let plan = match installer_plan(install, &staged, self.supervised, &forwarded, &unit) {
            Ok(plan) => plan,
            Err(error) => {
                remove_staged(&staged);
                return Err(AppError::refused(error));
            }
        };
        // Admitted in one step, so of two confirmations only one installs,
        // and only if the release it confirmed is still the one available.
        {
            let mut inner = self.lock()?;
            if inner.status == UpdateStatus::Installing {
                return Err(AppError::refused(
                    "An update is already being installed".to_owned(),
                ));
            }
            let current = inner
                .manifest
                .as_ref()
                .map(|signed| signed.manifest.version.as_str());
            if inner.status != UpdateStatus::Available || current != Some(version) {
                remove_staged(&staged);
                return Err(AppError::refused(
                    "The available release changed. Review it, then update again.".to_owned(),
                ));
            }
            inner.status = UpdateStatus::Installing;
            inner.error = None;
        }
        changed(app).await;
        let started_at = now_iso();
        let pending = |log: &str| PendingUpdate {
            version: version.to_owned(),
            from: install.version.clone(),
            started_at: started_at.clone(),
            log: log.to_owned(),
        };
        // Recorded first: the installer may stop this process before it returns.
        let started = match record_pending(app, pending("")).await {
            Ok(()) => start_installer(&plan).await,
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = started {
            remove_staged(&staged);
            self.failed(app, version, &started_at, &error).await?;
            return Err(AppError::refused(format!(
                "Could not install Patterm {version}: {error}"
            )));
        }
        // The installer is running: without its log path the record still says
        // what was installing.
        if let Err(error) = record_pending(app, pending(&plan.log)).await {
            tracing::warn!(%error, "updates.record_failed");
        }
        let version = version.to_owned();
        let bg_app = app.clone();
        tokio::spawn(async move {
            let started_at = started_at;
            let outcome = watch_installer(&plan.unit, &plan.log).await;
            let result = match outcome {
                // A lost installer leaves the record for the next launch to confirm.
                Ok(Watched::Lost) => Ok(()),
                // Finished without restarting this process; the next check
                // shows what is installed.
                Ok(Watched::Finished) => bg_app.updates.finished(&bg_app, &started_at).await,
                Err(error) => {
                    bg_app
                        .updates
                        .failed(&bg_app, &version, &started_at, &error)
                        .await
                }
            };
            if let Err(error) = result {
                tracing::warn!(%error, "updates.record_failed");
            }
        });
        Ok(UpdateApplied {
            quit: false,
            state: self.state(&app.db).await?,
        })
    }

    async fn finished(&self, app: &App, started_at: &str) -> AppResult<()> {
        self.lock()?.status = UpdateStatus::Idle;
        changed(app).await;
        self.settle(app, started_at).await
    }

    async fn failed(
        &self,
        app: &App,
        version: &str,
        started_at: &str,
        error: &str,
    ) -> AppResult<()> {
        {
            let mut inner = self.lock()?;
            inner.status = UpdateStatus::Error;
            inner.error = Some(format!("Could not install Patterm {version}: {error}"));
        }
        changed(app).await;
        self.settle(app, started_at).await
    }
}

impl Updates {
    /// Clears the pending record the install started at `started_at` wrote,
    /// and no other.
    async fn settle(&self, app: &App, started_at: &str) -> AppResult<()> {
        settings::modify::<UpdateRecord>(app, |stored| {
            let mut record = stored.clone();
            record
                .pending
                .take_if(|pending| pending.started_at == started_at);
            record
        })
        .await
        .map(drop)
    }
}

async fn record_pending(app: &App, pending: PendingUpdate) -> AppResult<()> {
    settings::modify::<UpdateRecord>(app, |stored| UpdateRecord {
        pending: Some(pending),
        ..stored.clone()
    })
    .await
    .map(drop)
}

/// Why this install can't run its installer, if it can't. Only a Rust release
/// that carries both the installer and the server verifier may update itself.
fn installer_unavailable(install: &ReleaseInstall, supervised: bool) -> Option<String> {
    if install.platform != "linux" {
        return Some("Update this server with its installer.".to_owned());
    }
    if !supervised {
        return Some(
            "This server is not running as the patterm service. Update it with install.sh --update."
                .to_owned(),
        );
    }
    if versions_home(&install.root).is_none() {
        return Some("This server was not installed by the release installer.".to_owned());
    }
    let installer = install.root.join("scripts/install-release.sh");
    if !installer.is_file() {
        return Some(format!(
            "This release package has no {}; update it with install.sh --update.",
            installer
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
        ));
    }
    if !install.root.join("target/release/patterm-server").is_file() {
        return Some(
            "This release package cannot verify an update. Update it with install.sh --update."
                .to_owned(),
        );
    }
    None
}

/// Writes the exact verified package and the signed manifest that approved it
/// into a private directory. The installer consumes these paths, so a source
/// path cannot be swapped between the check and the install.
fn stage_verified(
    data_dir: &Path,
    verified: &VerifiedRelease,
    signed: &SignedRelease,
) -> Result<StagedRelease, String> {
    let directory = data_dir.join("updates");
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| error.to_string())?;
    let package = directory.join(&verified.file);
    write_private(&package, &verified.archive)?;
    let manifest = directory.join("manifest.json");
    write_private(&manifest, &signed.body)?;
    let signature = directory.join("manifest.json.minisig");
    write_private(&signature, signed.signature.as_bytes())?;
    Ok(StagedRelease {
        version: verified.version.clone(),
        sha256: verified.sha256.clone(),
        package,
        manifest,
        signature,
    })
}

fn remove_staged(staged: &StagedRelease) {
    let _ = std::fs::remove_file(&staged.package);
    let _ = std::fs::remove_file(&staged.manifest);
    let _ = std::fs::remove_file(&staged.signature);
    if let Some(directory) = staged.package.parent() {
        let _ = std::fs::remove_dir(directory);
    }
}

fn write_private(path: &Path, contents: &[u8]) -> Result<(), String> {
    crate::util::write_private_atomic(path, contents).map_err(|error| error.to_string())
}

/// This server's own variables, passed on to the installer.
fn forwarded(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

async fn changed(app: &App) {
    events::data_changed(app, &[ChangeTopic::Updates]).await;
}

async fn request(http: &OutboundHttp, url: &str, accept: Option<&str>) -> Result<Vec<u8>, String> {
    request_bounded(http, url, accept, 1024 * 1024).await
}

async fn request_bounded(
    http: &OutboundHttp,
    url: &str,
    accept: Option<&str>,
    limit: usize,
) -> Result<Vec<u8>, String> {
    use futures_util::StreamExt as _;

    let mut pending = http
        .get(url)
        .header("user-agent", "Patterm updater")
        .timeout(Duration::from_secs(30));
    if let Some(accept) = accept {
        pending = pending.accept(accept);
    }
    let response = pending.stream().await.map_err(|error| error.to_string())?;
    if !response.successful() {
        let path =
            url::Url::parse(url).map_or_else(|_| url.to_owned(), |url| url.path().to_owned());
        return Err(format!("{path} returned {}", response.status().as_u16()));
    }
    if response
        .header("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|len| len > limit)
    {
        return Err(format!("{url} is larger than {limit} bytes"));
    }
    let mut body = Vec::new();
    let mut chunks = response.chunks();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|error| error.to_string())?;
        if chunk.len() > limit - body.len() {
            return Err(format!("{url} is larger than {limit} bytes"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn start_installer(plan: &InstallerPlan) -> Result<(), String> {
    let status = tokio::process::Command::new(&plan.command)
        .args(&plan.args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .map_err(|error| error.to_string())?;
    if status.success() {
        return Ok(());
    }
    Err(format!(
        "systemd-run exited with {}",
        status
            .code()
            .map_or_else(|| "a signal".to_owned(), |code| code.to_string())
    ))
}

enum Watched {
    Finished,
    /// This process can no longer tell, as when the installer stopped it.
    Lost,
}

/// Follows the installer's unit until it ends. The installer stops this
/// service when it succeeds, which also ends the watch: a check that cannot
/// run reports the installer as lost, never as failed.
async fn watch_installer(unit: &str, log: &str) -> Result<Watched, String> {
    loop {
        tokio::time::sleep(WATCH_INTERVAL).await;
        let Ok(output) = tokio::process::Command::new("systemctl")
            .args([
                "--user",
                "show",
                "--property=LoadState,ActiveState,Result",
                unit,
            ])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .await
        else {
            return Ok(Watched::Lost);
        };
        if !output.status.success() {
            return Ok(Watched::Lost);
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let property = |name: &str| {
            stdout
                .lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                .unwrap_or_default()
                .to_owned()
        };
        if property("LoadState") == "not-found" {
            return Ok(Watched::Finished);
        }
        let active = property("ActiveState");
        if ["active", "activating", "deactivating", "reloading"].contains(&active.as_str()) {
            continue;
        }
        let result = property("Result");
        if result == "success" {
            return Ok(Watched::Finished);
        }
        return Err(format!(
            "the installer ended with {}; see {log}",
            if result.is_empty() { active } else { result }
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Signs like minisign before 0.11 (unhashed "Ed"), with a key made for
    /// this test.
    struct Signer {
        key: ring::signature::Ed25519KeyPair,
        id: [u8; 8],
    }

    impl Signer {
        fn new() -> Self {
            let pkcs8 =
                ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                    .expect("key");
            Self {
                key: ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("key"),
                id: *b"verify!!",
            }
        }

        fn public_key(&self) -> String {
            use base64::Engine as _;
            use ring::signature::KeyPair as _;
            base64::engine::general_purpose::STANDARD
                .encode([b"Ed".as_slice(), &self.id, self.key.public_key().as_ref()].concat())
        }

        fn sign(&self, contents: &[u8], trusted: &str) -> String {
            use base64::Engine as _;
            let base64 = base64::engine::general_purpose::STANDARD;
            let signature = self.key.sign(contents);
            let global = self
                .key
                .sign(&[signature.as_ref(), trusted.as_bytes()].concat());
            format!(
                "untrusted comment: test\n{}\ntrusted comment: {trusted}\n{}\n",
                base64.encode([b"Ed".as_slice(), &self.id, signature.as_ref()].concat()),
                base64.encode(global.as_ref())
            )
        }
    }

    fn verify(signer: &Signer, release: LocalRelease<'_>) -> Result<VerifiedRelease, String> {
        verify_local_release(&signer.public_key(), release)
    }

    fn sha(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    fn release(
        signer: &Signer,
        version: &str,
        platform: &str,
        file: &str,
        archive: &[u8],
    ) -> (Vec<u8>, String) {
        let mut body = json!({
            "version": version,
            "prerelease": version.contains('-'),
            "commit": "0".repeat(40),
            "published_at": "2026-10-14T00:00:00Z"
        });
        body[platform] = json!(file);
        body[format!("{platform}-sha256")] = json!(hex::encode(Sha256::digest(archive)));
        let body = serde_json::to_vec_pretty(&body).expect("manifest");
        let signature = signer.sign(&body, &format!("patterm {version}"));
        (body, signature)
    }

    #[test]
    fn local_release_checks_the_signed_package_and_returns_its_bytes() {
        let signer = Signer::new();
        let archive = b"the archive bytes";
        let file = "patterm-1.2.3-linux-x64.tar.gz";
        let (manifest, signature) = release(&signer, "1.2.3", "linux-x64", file, archive);
        let verified = verify(
            &signer,
            LocalRelease {
                manifest: &manifest,
                signature: &signature,
                approved_sha256: &sha(archive),
                archive_name: file,
                archive: archive.to_vec(),
                expected_version: "1.2.3",
                platform: "linux",
                arch: "x64",
            },
        )
        .expect("the package verifies");
        assert_eq!(verified.version, "1.2.3");
        assert_eq!(verified.file, file);
        assert_eq!(verified.archive, archive);
        assert_eq!(verified.sha256, hex::encode(Sha256::digest(archive)));
    }

    #[test]
    fn an_authentic_same_version_reissue_needs_the_approved_digest() {
        let signer = Signer::new();
        let file = "patterm-1.2.3-linux-x64.tar.gz";
        let approved = b"archive A";
        let reissued = b"archive B";
        let (manifest, signature) = release(&signer, "1.2.3", "linux-x64", file, reissued);
        let approved_digest = sha(approved);
        assert_eq!(
            verify(
                &signer,
                LocalRelease {
                    manifest: &manifest,
                    signature: &signature,
                    approved_sha256: &approved_digest,
                    archive_name: file,
                    archive: reissued.to_vec(),
                    expected_version: "1.2.3",
                    platform: "linux",
                    arch: "x64",
                },
            )
            .expect_err("a different signed reissue is refused"),
            "The signed package digest does not match the approved SHA-256"
        );
        verify(
            &signer,
            LocalRelease {
                manifest: &manifest,
                signature: &signature,
                approved_sha256: &sha(reissued),
                archive_name: file,
                archive: reissued.to_vec(),
                expected_version: "1.2.3",
                platform: "linux",
                arch: "x64",
            },
        )
        .expect("the approved reissue verifies");
    }

    #[test]
    fn the_signed_file_must_be_the_canonical_release_name() {
        let signer = Signer::new();
        let archive = b"archive";
        let wrong = "patterm-9.9.9-linux-arm64.tar.gz";
        let (manifest, signature) = release(&signer, "1.2.3", "linux-x64", wrong, archive);
        assert_eq!(
            verify(
                &signer,
                LocalRelease {
                    manifest: &manifest,
                    signature: &signature,
                    approved_sha256: &sha(archive),
                    archive_name: wrong,
                    archive: archive.to_vec(),
                    expected_version: "1.2.3",
                    platform: "linux",
                    arch: "x64",
                },
            )
            .expect_err("a non-canonical signed name is refused"),
            "The signed linux-x64 package patterm-9.9.9-linux-arm64.tar.gz is not the canonical patterm-1.2.3-linux-x64.tar.gz"
        );
    }

    #[test]
    fn local_release_fails_closed_on_replaced_bytes() {
        let signer = Signer::new();
        let archive = b"archive";
        let file = "patterm-1.2.3-linux-x64.tar.gz";
        let (manifest, signature) = release(&signer, "1.2.3", "linux-x64", file, archive);
        let mut replaced = manifest.clone();
        replaced.push(b' ');
        assert_eq!(
            verify(
                &signer,
                LocalRelease {
                    manifest: &replaced,
                    signature: &signature,
                    approved_sha256: &sha(archive),
                    archive_name: file,
                    archive: archive.to_vec(),
                    expected_version: "1.2.3",
                    platform: "linux",
                    arch: "x64",
                },
            )
            .expect_err("a replaced manifest is refused"),
            "Signature verification failed"
        );
        assert_eq!(
            verify(
                &signer,
                LocalRelease {
                    manifest: &manifest,
                    signature: &signature,
                    approved_sha256: &sha(archive),
                    archive_name: file,
                    archive: archive.to_vec(),
                    expected_version: "9.9.9",
                    platform: "linux",
                    arch: "x64",
                },
            )
            .expect_err("a different owner version is refused"),
            "The manifest is for 1.2.3, not 9.9.9"
        );
    }

    #[test]
    fn local_release_refuses_wrong_package_and_sha() {
        let signer = Signer::new();
        let archive = b"archive";
        let file = "patterm-1.2.3-linux-x64.tar.gz";
        let (manifest, signature) = release(&signer, "1.2.3", "linux-x64", file, archive);
        assert_eq!(
            verify(
                &signer,
                LocalRelease {
                    manifest: &manifest,
                    signature: &signature,
                    approved_sha256: &sha(archive),
                    archive_name: file,
                    archive: archive.to_vec(),
                    expected_version: "1.2.3",
                    platform: "linux",
                    arch: "arm64",
                },
            )
            .expect_err("a missing arch is refused"),
            "The release has no linux-arm64 package"
        );
        assert_eq!(
            verify(
                &signer,
                LocalRelease {
                    manifest: &manifest,
                    signature: &signature,
                    approved_sha256: &sha(archive),
                    archive_name: "patterm-1.2.3-linux-x64-other.tar.gz",
                    archive: archive.to_vec(),
                    expected_version: "1.2.3",
                    platform: "linux",
                    arch: "x64",
                },
            )
            .expect_err("a different filename is refused"),
            "The archive patterm-1.2.3-linux-x64-other.tar.gz is not the signed linux-x64 package patterm-1.2.3-linux-x64.tar.gz"
        );
        assert_eq!(
            verify(
                &signer,
                LocalRelease {
                    manifest: &manifest,
                    signature: &signature,
                    approved_sha256: &sha(archive),
                    archive_name: file,
                    archive: b"tampered".to_vec(),
                    expected_version: "1.2.3",
                    platform: "linux",
                    arch: "x64",
                },
            )
            .expect_err("a different archive is refused"),
            "The archive's SHA-256 does not match the approved release digest"
        );
    }

    #[test]
    fn staging_keeps_the_exact_verified_bytes_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let data = tempfile::tempdir().expect("data");
        let signed = SignedRelease {
            manifest: ReleaseManifest {
                version: "1.2.3".into(),
                prerelease: false,
                published_at: "2026-10-14T00:00:00Z".into(),
                packages: BTreeMap::new(),
            },
            body: b"the signed manifest".to_vec(),
            signature: "the signature".into(),
            base: "https://releases.test/download/v1.2.3".into(),
        };
        let verified = VerifiedRelease {
            version: "1.2.3".into(),
            platform: "linux".into(),
            arch: "x64".into(),
            file: "patterm-1.2.3-linux-x64.tar.gz".into(),
            sha256: "a".repeat(64),
            archive: b"the archive bytes".to_vec(),
        };
        let staged = stage_verified(data.path(), &verified, &signed).expect("staged");
        assert_eq!(
            std::fs::read(&staged.package).expect("package"),
            b"the archive bytes"
        );
        assert_eq!(
            std::fs::read(&staged.manifest).expect("manifest"),
            b"the signed manifest"
        );
        assert_eq!(
            std::fs::read(&staged.signature).expect("signature"),
            b"the signature"
        );
        assert_eq!(
            std::fs::metadata(&staged.package)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(data.path().join("updates"))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}
