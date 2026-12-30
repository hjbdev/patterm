//! Figures agents show in their replies. [`native`] draws and stores today's.
//!
//! The rest is the HTML pages before them, kept by hash in
//! `rendered_figures`. Nothing makes or draws one now, but a paired host on an
//! older version still reads them.

pub mod images;
pub mod mcp_apps;
pub mod native;
pub mod native_templates;
pub mod templates;
pub mod videos;

use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::figures::StoredFigure;
use regex::Regex;
use serde::Serialize;

use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::events::{self, DataChanged};
use crate::mcp::Caller;
use crate::settings;

pub const MAX_DATA_CHARS: usize = 128_000;
const SETTING: &str = "agents.figures.v1";

static FIGURE_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[A-Za-z0-9_][A-Za-z0-9_-]{0,47}$").expect("figure ID pattern"));
/// Saved templates are named like `status-cards/verdict`: lowercase words
/// with hyphens, in up to four parts.
pub static TEMPLATE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("^[a-z0-9][a-z0-9-]{0,39}(?:/[a-z0-9][a-z0-9-]{0,39}){0,3}$")
        .expect("template name pattern")
});
pub const TEMPLATE_NAME_MESSAGE: &str =
    "use lowercase letters, digits and -, in parts split by /, such as status-cards/verdict";

// The figures switch. A tool's availability is checked without the
// database, so this holds the last value read or written: at start-up,
// on each change, and before each figure tool runs.
static ENABLED: AtomicBool = AtomicBool::new(true);

/// Whether agents may show pages in their replies.
pub async fn enabled(db: &Database) -> AppResult<bool> {
    let stored = settings::read_raw(db, SETTING).await?;
    let enabled = stored.as_deref() != Some("off");
    ENABLED.store(enabled, Ordering::Relaxed);
    Ok(enabled)
}

pub async fn set_enabled(app: &App, enabled: bool) -> AppResult<bool> {
    settings::store(&app.db, SETTING, if enabled { "on" } else { "off" }).await?;
    ENABLED.store(enabled, Ordering::Relaxed);
    events::dispatch(
        app,
        DataChanged {
            topics: vec![ChangeTopic::Settings],
        },
    )
    .await;
    Ok(enabled)
}

/// The figures switch as last read, for tool availability.
pub fn switched_off() -> bool {
    !ENABLED.load(Ordering::Relaxed)
}

pub(crate) fn outside(requested: &str) -> String {
    format!("\"{requested}\" must be an existing file inside your working directory or the project")
}

/// A stored page by its hash, or `None` when it isn't saved or no longer
/// reads.
pub async fn stored(db: &Database, sha256: &str) -> AppResult<Option<StoredFigure>> {
    if !is_sha256(sha256) {
        return Ok(None);
    }
    let payload: Option<String> =
        sqlx::query_scalar("select payload_json from rendered_figures where sha256 = ?")
            .bind(sha256)
            .fetch_optional(db.read())
            .await?;
    let Some(mut figure) =
        payload.and_then(|json| serde_json::from_str::<StoredFigure>(&json).ok())
    else {
        return Ok(None);
    };
    for media in [&mut figure.images, &mut figure.videos] {
        if let Some(entries) = media {
            entries.retain(|_, hash| is_sha256(hash));
            if entries.is_empty() {
                *media = None;
            }
        }
    }
    Ok(Some(figure))
}

/// Where a caller's files may come from: its working directory and its
/// project.
pub(crate) struct Roots {
    cwd: Option<PathBuf>,
    /// Each root resolved once, before any file is opened.
    real: Vec<PathBuf>,
}

impl Roots {
    pub(crate) async fn of(caller: &Caller) -> Self {
        let named: Vec<PathBuf> = [&caller.cwd, &caller.project_path]
            .into_iter()
            .flatten()
            .filter(|root| !root.is_empty())
            .map(PathBuf::from)
            .collect();
        let mut real = Vec::new();
        for root in &named {
            if let Ok(resolved) = patterm_platform::fs::canonicalize_async(&root).await {
                real.push(resolved);
            }
        }
        Self {
            cwd: named.first().cloned(),
            real,
        }
    }

    /// The real path of a file the page names, when it is inside a root.
    pub(crate) async fn file(&self, requested: &str) -> Option<PathBuf> {
        let base = self.cwd.as_ref()?;
        let real = patterm_platform::fs::canonicalize_async(&lexical(&base.join(requested)))
            .await
            .ok()?;
        self.contains(&real).then_some(real)
    }

    fn contains(&self, real: &Path) -> bool {
        self.real.iter().any(|root| real.starts_with(root))
    }
}

/// `path` with `.` and `..` resolved by name, as Node's `path.resolve`
/// does before the file system sees it.
fn lexical(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

pub fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Renews a stored file's time for retention; fails when it is gone.
async fn touch(path: &Path) -> io::Result<()> {
    let file = tokio::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .await?
        .into_std()
        .await;
    let now = std::time::SystemTime::now();
    tokio::task::spawn_blocking(move || {
        file.set_times(
            std::fs::FileTimes::new()
                .set_accessed(now)
                .set_modified(now),
        )
    })
    .await
    .map_err(io::Error::other)?
}

/// A string's length as JavaScript counts it, in UTF-16 code units, as the
/// TypeScript server's limits did.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// JSON as JavaScript's `JSON.stringify` writes it, so stored pages and
/// template versions hash as the TypeScript server's did: whole floats
/// without `.0`, and exponents only where JavaScript uses them.
pub fn js_json(value: &impl Serialize) -> String {
    let mut out = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, JsNumbers);
    // Serialising JSON values and strings into memory can't fail.
    let _ = value.serialize(&mut serializer);
    String::from_utf8(out).unwrap_or_default()
}

struct JsNumbers;

impl serde_json::ser::Formatter for JsNumbers {
    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        writer.write_all(js_number(value).as_bytes())
    }
}

/// A number as JavaScript writes it (`Number.prototype.toString`).
pub fn js_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    // Rust's shortest round-trip digits are JavaScript's; only the layout
    // differs.
    let formatted = format!("{:e}", value.abs());
    let (mantissa, exponent) = formatted.split_once('e').unwrap_or((&formatted, "0"));
    let digits = mantissa.replace('.', "");
    let k = digits.len() as i32;
    let n = exponent.parse::<i32>().unwrap_or(0) + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let exponent = n - 1;
        let sign = if exponent < 0 { '-' } else { '+' };
        let lead = if k == 1 {
            digits.clone()
        } else {
            format!("{}.{}", &digits[..1], &digits[1..])
        };
        format!("{lead}e{sign}{}", exponent.abs())
    };
    if value < 0.0 {
        format!("-{body}")
    } else {
        body
    }
}
