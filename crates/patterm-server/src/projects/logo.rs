//! Finds image files in a project that look like its logo, and stores the
//! one the owner picks or uploads.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use patterm_protocol::projects::{LogoCandidate, LogoCandidates, Project};
use regex::Regex;
use serde_json::json;

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::timeline::{Actor, TimelineEvent};

/// Logos ride along with every project summary, so the client scales them
/// down before saving.
const MAX_LOGO_BYTES: usize = 64 * 1024;
const MAX_CANDIDATE_BYTES: u64 = 512 * 1024;
const MAX_CANDIDATES: usize = 8;
const MAX_SCAN_DEPTH: usize = 4;
const MAX_SCAN_DIRECTORIES: usize = 400;
const SKIPPED_DIRECTORIES: [&str; 8] = [
    "node_modules",
    "vendor",
    "dist",
    "target",
    "coverage",
    "storage",
    "out",
    "tmp",
];
const NAME_RANK: [&str; 7] = [
    "logo",
    "logomark",
    "logo-mark",
    "app-icon",
    "icon",
    "favicon",
    "apple-touch-icon",
];
const EXTENSION_RANK: [&str; 4] = ["svg", "png", "webp", "ico"];

/// Favicons, app icons and logos, with optional size suffixes such as `-192`
/// or `-32x32`. Plain `icon_*.svg` UI glyphs aren't logos.
static CANDIDATE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(logo|logomark|logo-mark|app-icon|icon|favicon|apple-touch-icon)(?:[-_@.]?(?:\d+(?:x\d+)?|\dx|maskable-\d+))?\.(svg|png|ico|webp)$",
    )
    .expect("the candidate pattern is valid")
});
static SIZE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)(?:x\d+)?\.\w+$").expect("the size pattern is valid"));
static LOGO_DATA_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^data:(image/(?:png|jpeg|webp));base64,([A-Za-z0-9+/]+={0,2})$")
        .expect("the data URL pattern is valid")
});
static SVG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<svg[\s>]").expect("the SVG pattern is valid"));

pub async fn candidates(db: &Database, project_id: &str) -> AppResult<LogoCandidates> {
    let root = PathBuf::from(super::find(db, project_id).await?.path);
    tokio::task::spawn_blocking(move || LogoCandidates {
        candidates: scan(&root),
    })
    .await
    .map_err(AppError::internal)
}

/// Sets or, with `None`, removes a project's logo.
pub async fn set(
    app: &App,
    project_id: &str,
    logo: Option<String>,
    actor: &Actor,
) -> AppResult<Project> {
    if let Some(logo) = &logo {
        check(logo)?;
    }
    let mut tx = app.db.begin().await?;
    let mut project = super::find_for_update_in(&mut tx, project_id).await?;
    sqlx::query("update projects set logo = ?, updated_at = ? where id = ?")
        .bind(logo.as_deref())
        .bind(crate::time::now_iso())
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
    TimelineEvent {
        event_type: if logo.is_some() {
            "project.logo_set"
        } else {
            "project.logo_removed"
        },
        project_id: Some(project_id),
        session_id: None,
        process_id: None,
        actor,
        metadata: json!({}),
    }
    .append_in(&mut tx)
    .await?;
    tx.commit().await?;
    super::changed(app).await;
    project.logo.clone_from(&logo);
    Ok(project)
}

fn check(logo: &str) -> AppResult<()> {
    let refused = |message: &str| AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message);
    let malformed = || refused("Logo must be a PNG, JPEG, or WebP data URL");
    let captures = LOGO_DATA_URL.captures(logo).ok_or_else(malformed)?;
    let bytes = BASE64.decode(&captures[2]).map_err(|_| malformed())?;
    if bytes.len() > MAX_LOGO_BYTES {
        return Err(refused("Logo must be at most 64 KiB"));
    }
    if sniff(&bytes) != Some(&captures[1]) {
        return Err(refused("Logo content does not match its type"));
    }
    Ok(())
}

/// Breadth first, so shallow files are found before a deep tree runs the
/// scan out.
fn scan(root: &Path) -> Vec<LogoCandidate> {
    let mut found = Vec::new();
    let mut queue = VecDeque::from([(root.to_path_buf(), 0)]);
    let mut visited = 0;
    while let Some((directory, depth)) = queue.pop_front() {
        if visited == MAX_SCAN_DIRECTORIES {
            break;
        }
        visited += 1;
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if kind.is_dir() {
                let hidden = name.starts_with('.') && name != ".github";
                if depth < MAX_SCAN_DEPTH
                    && !hidden
                    && !SKIPPED_DIRECTORIES.contains(&name.as_str())
                {
                    queue.push_back((entry.path(), depth + 1));
                }
            } else if kind.is_file() && CANDIDATE_NAME.is_match(&name) {
                found.push(entry.path());
            }
        }
    }

    found.sort_by(|a, b| {
        rank(a)
            .total_cmp(&rank(b))
            .then_with(|| a.components().count().cmp(&b.components().count()))
            .then_with(|| a.cmp(b))
    });
    // Sizes of one icon look alike, so each folder offers its best of each kind.
    let mut offered = HashSet::new();
    let mut candidates = Vec::new();
    for file in found {
        if candidates.len() == MAX_CANDIDATES {
            break;
        }
        let kind = (file.parent().map(Path::to_path_buf), name_kind(&file));
        if offered.contains(&kind) {
            continue;
        }
        let Some(data_url) = data_url(&file) else {
            continue;
        };
        offered.insert(kind);
        candidates.push(LogoCandidate {
            path: file
                .strip_prefix(root)
                .unwrap_or(&file)
                .to_string_lossy()
                .into_owned(),
            data_url,
        });
    }
    candidates
}

/// Logos before icons before favicons, vector before raster, then larger
/// rasters first.
fn rank(file: &Path) -> f64 {
    let name = file_name(file);
    let Some(captures) = CANDIDATE_NAME.captures(name) else {
        return f64::MAX;
    };
    let position = |list: &[&str], value: &str| {
        list.iter()
            .position(|item| item.eq_ignore_ascii_case(value))
            .unwrap_or(list.len()) as f64
    };
    let size = SIZE
        .captures(name)
        .and_then(|size| size[1].parse::<f64>().ok())
        .unwrap_or(0.0);
    position(&NAME_RANK, &captures[1]) * 100.0 + position(&EXTENSION_RANK, &captures[2]) * 10.0
        - size.min(1024.0) / 1024.0
}

fn name_kind(file: &Path) -> String {
    CANDIDATE_NAME
        .captures(file_name(file))
        .map(|captures| captures[1].to_lowercase())
        .unwrap_or_default()
}

fn file_name(file: &Path) -> &str {
    file.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
}

/// The file as a data URL, when its content matches its extension.
fn data_url(file: &Path) -> Option<String> {
    let size = std::fs::metadata(file).ok()?.len();
    if size == 0 || size > MAX_CANDIDATE_BYTES {
        return None;
    }
    let bytes = std::fs::read(file).ok()?;
    let extension = file.extension()?.to_str()?.to_lowercase();
    let mime = match extension.as_str() {
        "svg" if SVG.is_match(&String::from_utf8_lossy(&bytes)) => "image/svg+xml",
        "ico" if bytes.starts_with(&[0, 0, 1, 0]) => "image/x-icon",
        "png" if sniff(&bytes) == Some("image/png") => "image/png",
        "webp" if sniff(&bytes) == Some("image/webp") => "image/webp",
        _ => return None,
    };
    Some(format!("data:{mime};base64,{}", BASE64.encode(&bytes)))
}

/// The image type that a file's first bytes announce.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}
