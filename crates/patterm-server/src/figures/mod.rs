//! HTML figures: pages agents show in their replies with `html_render`.
//!
//! An agent sends its own page, or names a saved template and the data it
//! draws. Patterm checks it, copies the local images and videos it shows
//! into content-addressed stores, and keeps the validated page by its hash
//! in `rendered_figures`, so a reply that keeps only `{ id, sha256 }` still
//! draws. The page appears only where the reply places its
//! `[patterm_figure:id]`; the client draws it in the sandboxed
//! `/figure-frame`.

pub mod images;
pub mod mcp_apps;
pub mod page;
pub mod templates;
pub mod videos;

use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::figures::{FigurePage, RenderedHtmlFigure, StoredFigure};
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events::{self, DataChanged};
use crate::mcp::Caller;
use crate::settings;
use crate::util::js_trim;
use images::FigureImages;
use videos::{FigureVideos, MAX_VIDEO_BYTES};

pub const MAX_HTML_CHARS: usize = 512_000;
pub const MAX_DATA_CHARS: usize = 128_000;
const MAX_TITLE_CHARS: usize = 200;
const MAX_TEMPLATE_NAME_CHARS: usize = 120;
const MAX_INPUT_ERRORS: usize = 8;
const SETTING: &str = "agents.figures.v1";
const ARGUMENTS: [&str; 7] = [
    "id", "title", "html", "template", "version", "data", "height",
];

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

/// The stores a figure's local files are copied into.
#[derive(Debug)]
pub struct Figures {
    pub images: FigureImages,
    pub videos: FigureVideos,
}

impl Figures {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            images: FigureImages::new(data_dir),
            videos: FigureVideos::new(data_dir),
        }
    }
}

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

/// `html_render`: checks the page, stores the local files it shows and the
/// page itself, and returns the reference the reply places.
pub async fn render(app: &App, caller: &Caller, args: &Map<String, Value>) -> AppResult<Value> {
    let input = RenderInput::read(args).map_err(|errors| rejected(&errors))?;
    let id = input
        .id
        .clone()
        .unwrap_or_else(|| format!("fig_{}", hex::encode(rand::random::<[u8; 3]>())));
    let reference = format!("[patterm_figure:{id}]");
    let shown = format!(
        "Not shown yet. Put {reference} on its own line in your reply where it belongs and write around it; do not describe what the page already shows."
    );
    let mut page = Map::new();
    if let Some(id) = &input.id {
        page.insert("id".into(), json!(id));
    }
    page.insert("title".into(), json!(input.title));
    if let Some(height) = args.get("height") {
        page.insert("height".into(), height.clone());
    }
    let mut reply = Map::new();
    reply.insert("ok".into(), json!(true));
    reply.insert("ref".into(), json!(reference));
    reply.insert("shown".into(), json!(shown));
    if let Some(template) = input.template {
        let data = args.get("data").cloned().unwrap_or(Value::Null);
        let (name, version) = templates::check(&app.db, &template, input.version, &data)
            .await?
            .map_err(|errors| rejected(&errors))?;
        page.insert("template".into(), json!(template));
        page.insert("data".into(), data);
        let drawn = json!({ "name": name, "version": version });
        let sha256 = save(&app.db, json!({ "page": page, "template": drawn })).await?;
        reply.insert("template".into(), drawn);
        reply.insert("sha256".into(), json!(sha256));
        return Ok(Value::Object(reply));
    }
    let html = input.html.unwrap_or_default();
    let local = store_local(&app.figures, caller, &html).await?;
    let (images, videos) = (local.images, local.videos);
    let errors = [local.image_errors, local.video_errors].concat();
    if !errors.is_empty() {
        return Err(rejected(&errors));
    }
    page.insert("html".into(), json!(html));
    let mut stored = Map::new();
    stored.insert("page".into(), Value::Object(page));
    if !images.is_empty() {
        stored.insert("images".into(), Value::Object(images.clone()));
        reply.insert("images".into(), Value::Object(images));
    }
    if !videos.is_empty() {
        stored.insert("videos".into(), Value::Object(videos.clone()));
        reply.insert("videos".into(), Value::Object(videos));
    }
    let sha256 = save(&app.db, Value::Object(stored)).await?;
    reply.insert("sha256".into(), json!(sha256));
    Ok(Value::Object(reply))
}

/// The local images and videos a page shows, copied into the figure
/// stores, with what couldn't be.
pub struct StoredLocal {
    /// Each requested path's image hash.
    pub images: Map<String, Value>,
    pub videos: Map<String, Value>,
    pub image_errors: Vec<String>,
    pub video_errors: Vec<String>,
}

pub async fn store_local(figures: &Figures, caller: &Caller, html: &str) -> AppResult<StoredLocal> {
    let roots = Roots::of(caller).await;
    let mut image_errors = Vec::new();
    let mut images = Map::new();
    for requested in image_paths(html) {
        let Some(file) = roots.file(&requested).await else {
            image_errors.push(outside(&requested));
            continue;
        };
        match figures.images.from_file(&file).await {
            Some(sha256) => {
                images.insert(requested, json!(sha256));
            }
            None => image_errors.push(format!(
                "\"{requested}\" is not a PNG, JPEG, GIF or WebP image under 10 MB"
            )),
        }
    }
    let mut video_errors = Vec::new();
    let mut videos = Map::new();
    for requested in video_paths(html) {
        let Some(file) = roots.file(&requested).await else {
            video_errors.push(outside(&requested));
            continue;
        };
        match figures
            .videos
            .from_file(&file, |real| roots.contains(real))
            .await
        {
            Some(video) => {
                videos.insert(requested, json!(video.sha256));
            }
            None => video_errors.push(format!(
                "\"{requested}\" is not an MP4 or WebM video under {} MB",
                MAX_VIDEO_BYTES / 1024 / 1024
            )),
        }
    }
    Ok(StoredLocal {
        images,
        videos,
        image_errors,
        video_errors,
    })
}

pub(crate) fn outside(requested: &str) -> String {
    format!("\"{requested}\" must be an existing file inside your working directory or the project")
}

fn rejected(errors: &[String]) -> AppError {
    AppError::http(
        StatusCode::UNPROCESSABLE_ENTITY,
        format!(
            "html_render: nothing was rendered. Fix these and call again:\n{}",
            templates::bullets(errors)
        ),
    )
}

/// `html_render`'s arguments, checked as the TypeScript server's zod
/// schema checked them, with its messages. The input schema has already
/// checked their types.
struct RenderInput {
    id: Option<String>,
    title: String,
    html: Option<String>,
    template: Option<String>,
    version: Option<i64>,
}

impl RenderInput {
    fn read(args: &Map<String, Value>) -> Result<Self, Vec<String>> {
        let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_owned);
        let mut issues = Vec::new();
        let id = text("id");
        if id.as_deref().is_some_and(|id| !FIGURE_ID.is_match(id)) {
            issues.push("id: use letters, digits, _ and -, up to 48".to_owned());
        }
        let title = js_trim(&text("title").unwrap_or_default()).to_owned();
        if utf16_len(&title) < 1 {
            issues.push("title: String must contain at least 1 character(s)".to_owned());
        }
        if utf16_len(&title) > MAX_TITLE_CHARS {
            issues.push(format!(
                "title: String must contain at most {MAX_TITLE_CHARS} character(s)"
            ));
        }
        let html = text("html");
        if let Some(html) = &html {
            if html.is_empty() {
                issues.push("html: send the page as html".to_owned());
            } else if utf16_len(html) > MAX_HTML_CHARS {
                issues.push(format!(
                    "html: keep the page under {MAX_HTML_CHARS} characters"
                ));
            }
        }
        let template = text("template");
        if let Some(template) = &template {
            if utf16_len(template) > MAX_TEMPLATE_NAME_CHARS {
                issues.push(format!(
                    "template: String must contain at most {MAX_TEMPLATE_NAME_CHARS} character(s)"
                ));
            }
            if !TEMPLATE_NAME.is_match(template) {
                issues.push(format!("template: {TEMPLATE_NAME_MESSAGE}"));
            }
        }
        let version = args
            .get("version")
            .and_then(Value::as_f64)
            .map(|version| version as i64);
        if version.is_some_and(|version| version < 1) {
            issues.push("version: Number must be greater than or equal to 1".to_owned());
        }
        let unknown: Vec<String> = args
            .keys()
            .filter(|key| !ARGUMENTS.contains(&key.as_str()))
            .map(|key| format!("'{key}'"))
            .collect();
        if !unknown.is_empty() {
            issues.push(format!(
                "input: Unrecognized key(s) in object: {}",
                unknown.join(", ")
            ));
        }
        let data = args.contains_key("data");
        match (&html, &template) {
            (Some(_), Some(_)) => {
                issues.push("template: send html or template, not both".to_owned())
            }
            (None, None) => issues.push(
                "html: send the page as html, or name a saved template with its data".to_owned(),
            ),
            _ => {}
        }
        if template.is_none() && (data || version.is_some()) {
            let field = if data { "data" } else { "version" };
            issues.push(format!("{field}: data and version go with template"));
        }
        if template.is_some() && !data {
            issues.push("data: send the data the template draws".to_owned());
        }
        if !issues.is_empty() {
            issues.truncate(MAX_INPUT_ERRORS);
            return Err(issues);
        }
        Ok(Self {
            id,
            title,
            html,
            template,
            version,
        })
    }
}

/// Stores a validated page by the hash of its JSON and returns the hash.
async fn save(db: &Database, figure: Value) -> AppResult<String> {
    let payload = js_json(&figure);
    let sha256 = hex::encode(Sha256::digest(&payload));
    sqlx::query(
        "insert or ignore into rendered_figures (sha256, payload_json, created_at) values (?, ?, ?)",
    )
    .bind(&sha256)
    .bind(&payload)
    .bind(crate::time::now_iso())
    .execute(db.write())
    .await?;
    Ok(sha256)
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

/// Loads a stored HTML figure and assembles the full document ready for the
/// sandboxed `/figure-frame` iframe (theme CSS, fonts, bootstrap bridge,
/// template data, inline data-URL images, and video placeholders).
pub async fn rendered_document(app: &App, sha256: &str) -> AppResult<Option<RenderedHtmlFigure>> {
    let Some(stored) = stored(&app.db, sha256).await? else {
        return Ok(None);
    };
    let (title, height, source_html, data) = match &stored.page {
        FigurePage::Html {
            title,
            html,
            height,
            ..
        } => (title.clone(), *height, html.clone(), None),
        FigurePage::Template {
            title,
            template,
            data,
            height,
            ..
        } => {
            let (name, version) = match &stored.template {
                Some(reference) => (reference.name.as_str(), reference.version),
                None => (template.as_str(), 1),
            };
            let Some(tpl) = templates::page(&app.db, name, version).await? else {
                return Ok(None);
            };
            (title.clone(), *height, tpl.html, Some(data))
        }
    };
    let directory = crate::transcript_images::directory(&app.config.data_dir);
    let mut image_urls = Vec::new();
    if let Some(images) = &stored.images {
        for (requested, img_sha) in images {
            if let Some(image) = crate::transcript_images::read(&directory, img_sha).await {
                image_urls.push((
                    requested.clone(),
                    format!("data:{};base64,{}", image.mime, image.data),
                ));
            }
        }
    }
    let with_images = page::replace_images(&source_html, &image_urls);
    let (with_media, videos) = match &stored.videos {
        Some(videos) => page::replace_videos(&with_images, videos),
        None => (with_images, std::collections::HashMap::new()),
    };
    let appearance =
        crate::settings::read::<patterm_protocol::settings::AppearanceSettings>(&app.db).await?;
    let fonts = page::font_css(&appearance, &app.config.renderer_dir.join("figure-fonts")).await;
    let html = page::prepare_with_data(&with_media, &fonts, data);
    Ok(Some(RenderedHtmlFigure {
        sha256: sha256.to_owned(),
        title,
        height,
        html,
        source_html,
        template: stored.template,
        videos,
    }))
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

/// The HTML and CSS syntax a figure names an asset by. Storage captures the
/// files a page shows; rendering rewrites the same matches in place. Every
/// pattern puts the text before the value in group 1, a double- or
/// single-quoted value in groups 2 and 3, a bare `url()` value in group 4,
/// and the `url()` suffix in group 5.
static IMG_SRC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(<img(?-u:\b)[^>]*?(?-u:\b)src\s*=\s*)(?:"([^"']+)"|'([^"']+)')"#)
        .expect("img pattern")
});
static VIDEO_POSTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(<video(?-u:\b)[^>]*?(?-u:\b)poster\s*=\s*)(?:"([^"']+)"|'([^"']+)')"#)
        .expect("poster pattern")
});
static CSS_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(url\(\s*)(?:"([^"')\s]+)"|'([^"')\s]+)'|([^"')\s]+))(\s*\))"#)
        .expect("url pattern")
});
static VIDEO_SRC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(<(?:video|source)(?-u:\b)[^>]*?(?-u:\b)src\s*=\s*)(?:"([^"']+)"|'([^"']+)')"#,
    )
    .expect("video pattern")
});
static DRIVE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z]:[\\/]").expect("drive pattern"));
static SCHEME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z][a-zA-Z0-9+.-]*:").expect("scheme pattern"));

/// A path, not a URL. A Windows drive (`C:\` or `C:/`) looks like a URL
/// scheme.
fn is_local(value: &str) -> bool {
    DRIVE.is_match(value)
        || (!SCHEME.is_match(value) && !value.starts_with("//") && !value.starts_with('#'))
}

fn local_paths(page: &str, patterns: &[&Regex]) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for pattern in patterns {
        for captures in pattern.captures_iter(page) {
            let Some(value) = captures.iter().skip(2).flatten().next() else {
                continue;
            };
            let value = value.as_str();
            if is_local(value) && !paths.iter().any(|path| path == value) {
                paths.push(value.to_owned());
            }
        }
    }
    paths
}

/// Local files a page shows through `<img src>`, a video's poster or CSS
/// `url()`.
pub fn image_paths(page: &str) -> Vec<String> {
    local_paths(page, &[&IMG_SRC, &VIDEO_POSTER, &CSS_URL])
}

/// Local files a page plays through `<video src>` or `<source src>`.
pub fn video_paths(page: &str) -> Vec<String> {
    local_paths(page, &[&VIDEO_SRC])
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
