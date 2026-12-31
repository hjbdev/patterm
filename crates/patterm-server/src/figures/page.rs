//! A page as the reply column draws it, for `html_preview`: Patterm's theme,
//! the user's typefaces and the bootstrap go first in its `<head>`, and its
//! stored local images become data URLs. The client builds the same page
//! from `app/Services/HtmlFigure.ts`, which this follows.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::LazyLock;

use base64::Engine as _;
use patterm_protocol::settings::{AppearanceSettings, TerminalFontPreset, UiFontPreset};
use regex::{Captures, Regex};
use serde_json::Value;

use super::{CSS_URL, IMG_SRC, VIDEO_POSTER, VIDEO_SRC};

/// Patterm is dark only. Full colours, so pages use `var(--x)` directly.
const THEME: &[(&str, &str)] = &[
    ("--background", "hsl(0 0% 8.2%)"),
    ("--foreground", "hsl(0 0% 98%)"),
    ("--card", "hsl(0 0% 8.2%)"),
    ("--popover", "hsl(0 0% 11%)"),
    ("--muted", "hsl(240 3.7% 15.9%)"),
    ("--muted-foreground", "hsl(240 5% 64.9%)"),
    ("--border", "hsl(240 3.7% 15.9%)"),
    ("--primary", "hsl(0 0% 98%)"),
    ("--primary-foreground", "hsl(240 5.9% 10%)"),
    ("--accent", "hsl(217 91% 64%)"),
    ("--success", "hsl(142 70% 45%)"),
    ("--warning", "hsl(38 92% 55%)"),
    ("--destructive", "hsl(0 90.6% 70.8%)"),
    ("--chart-1", "hsl(217 91% 64%)"),
    ("--chart-2", "hsl(173 58% 50%)"),
    ("--chart-3", "hsl(38 92% 60%)"),
    ("--chart-4", "hsl(262 83% 72%)"),
    ("--chart-5", "hsl(330 81% 68%)"),
    ("--chart-6", "hsl(142 60% 55%)"),
    ("--radius", "12px"),
    ("--font-sans", "Inter, ui-sans-serif, system-ui, sans-serif"),
    (
        "--font-mono",
        "ui-monospace, SFMono-Regular, Menlo, \"Cascadia Mono\", Consolas, monospace",
    ),
];

/// Element defaults sit in `:where()` so any rule in the page wins.
const ELEMENT_CSS: &str = ":where(html,body){margin:0;padding:0;background:transparent;color:var(--foreground);font:14px/1.5 var(--font-sans);-webkit-font-smoothing:antialiased}
:where(html){scrollbar-width:none}
:where(table){width:100%;border-collapse:collapse;font-variant-numeric:tabular-nums}
:where(th){padding:6px 12px 6px 0;border-bottom:1px solid var(--border);color:var(--muted-foreground);font-weight:500;text-align:left}
:where(td){padding:6px 12px 6px 0;border-bottom:1px solid var(--border)}
:where(a){color:var(--accent)}
:where(code,pre,kbd){font-family:var(--font-mono);font-size:12px}
:where(button){font:inherit;color:inherit;background:var(--muted);border:1px solid var(--border);border-radius:8px;padding:4px 10px;cursor:pointer}
:where(button:disabled){opacity:.5;cursor:default}";

/// Reports the page's height, hands links to Patterm and exposes the
/// answer bridge.
const BOOTSTRAP: &str = include_str!("bootstrap.js");

const SUBSETS: &[(&str, &str)] = &[
    (
        "latin",
        "U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+0304,U+0308,U+0329,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD",
    ),
    (
        "latin-ext",
        "U+0100-02BA,U+02BD-02C5,U+02C7-02CC,U+02CE-02D7,U+02DD-02FF,U+0304,U+0308,U+0329,U+1D00-1DBF,U+1E00-1E9F,U+1EF2-1EFF,U+2020,U+20A0-20AB,U+20AD-20C0,U+2113,U+2C60-2C7F,U+A720-A7FF",
    ),
];
const SANS_WEIGHTS: &[u32] = &[400, 500, 600, 700];
const MONO_WEIGHTS: &[u32] = &[400, 700];
/// Vendored under `ui/assets/fonts/<slug>`, and copied to the
/// build's `figure-fonts`.
const BUNDLED: &[&str] = &[
    "inter",
    "geist",
    "fira-sans",
    "ibm-plex-sans",
    "jetbrains-mono",
    "geist-mono",
    "fira-code",
    "iosevka",
    "ibm-plex-mono",
    "source-code-pro",
    "comic-mono",
];

const DEFAULT_SANS: &str = "Inter, ui-sans-serif, system-ui, sans-serif";
const DEFAULT_MONO: &str = "\"JetBrainsMono Nerd Font\", \"JetBrainsMono Nerd Font Mono\", \"JetBrains Mono\", ui-monospace, SFMono-Regular, Menlo, \"Cascadia Mono\", Consolas, monospace";

/// The agent's page with the theme, fonts and bootstrap first in `<head>`,
/// so its own rules and scripts follow them.
pub fn prepare(page: &str, font_css: &str) -> String {
    prepare_with_data(page, font_css, None)
}

/// Like [`prepare`], optionally injecting template data both as
/// `<script type="application/json" id="data">` and as `patterm.data`.
pub fn prepare_with_data(page: &str, font_css: &str, data: Option<&Value>) -> String {
    let mut head = String::from("<style id=\"patterm-theme\">:root{color-scheme:dark;");
    let theme: Vec<String> = THEME
        .iter()
        .map(|(name, value)| format!("{name}:{value}"))
        .collect();
    head.push_str(&theme.join(";"));
    head.push_str("}\n");
    head.push_str(ELEMENT_CSS);
    head.push_str("</style>");
    if !font_css.is_empty() {
        let _ = write!(head, "<style id=\"patterm-fonts\">{font_css}</style>");
    }
    let data_literal = match data {
        Some(value) => {
            escape_inline_json(&serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned()))
        }
        None => "null".to_owned(),
    };
    if data.is_some() {
        let _ = write!(
            head,
            "<script type=\"application/json\" id=\"data\">{data_literal}</script>"
        );
    }
    let _ = write!(
        head,
        "<script>{}</script>",
        BOOTSTRAP
            .trim_end()
            .replace("__PATTERM_FIGURE_DATA__", &data_literal)
    );
    insert_head(page, &head)
}

/// Escapes characters that could prematurely terminate an inline `<script>` tag
/// or break JS string parsing inside HTML.
fn escape_inline_json(json: &str) -> String {
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Swaps each stored local video path in `<video src>` / `<source src>` for a
/// unique placeholder token so `figure-frame.html` can substitute Blob URLs.
pub fn replace_videos(
    page: &str,
    videos: &std::collections::HashMap<String, String>,
) -> (String, std::collections::HashMap<String, String>) {
    if videos.is_empty() {
        return (page.to_owned(), std::collections::HashMap::new());
    }
    let mut path_to_placeholder: Vec<(String, String)> = Vec::new();
    let mut placeholder_to_sha: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut keys: Vec<(&String, &String)> = videos.iter().collect();
    keys.sort_by(|a, b| a.0.cmp(b.0));
    for (idx, (path, sha)) in keys.into_iter().enumerate() {
        let token = format!("__PATTERM_VIDEO_{idx}__");
        path_to_placeholder.push((path.clone(), token.clone()));
        placeholder_to_sha.insert(token, sha.clone());
    }
    let replaced = VIDEO_SRC
        .replace_all(page, |captures: &Captures| {
            let whole = captures.get(0).map_or("", |all| all.as_str());
            let before = captures.get(1).map_or("", |before| before.as_str());
            let (value, quote) = match (captures.get(2), captures.get(3), captures.get(4)) {
                (Some(value), _, _) => (value.as_str(), "\""),
                (_, Some(value), _) => (value.as_str(), "'"),
                (_, _, Some(value)) => (value.as_str(), "\""),
                _ => return whole.to_owned(),
            };
            match path_to_placeholder.iter().find(|(p, _)| p == value) {
                Some((_, token)) => format!("{before}{quote}{token}{quote}"),
                None => whole.to_owned(),
            }
        })
        .into_owned();
    (replaced, placeholder_to_sha)
}

static HEAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<head(?-u:\b)[^>]*>").expect("head pattern"));
static HTML: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<html(?-u:\b)[^>]*>").expect("html pattern"));
static DOCTYPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*<!doctype[^>]*>").expect("doctype pattern"));

fn insert_head(page: &str, head: &str) -> String {
    if let Some(opening) = HEAD.find(page) {
        return format!("{}{head}{}", &page[..opening.end()], &page[opening.end()..]);
    }
    if let Some(html) = HTML.find(page) {
        return format!(
            "{}<head>{head}</head>{}",
            &page[..html.end()],
            &page[html.end()..]
        );
    }
    match DOCTYPE.find(page) {
        Some(doctype) => format!(
            "{}<head>{head}</head>{}",
            doctype.as_str(),
            &page[doctype.end()..]
        ),
        None => format!("<!doctype html><head>{head}</head>{page}"),
    }
}

/// Swaps each stored local path for its data URL; the frame cannot read
/// files.
pub fn replace_images(page: &str, urls: &[(String, String)]) -> String {
    if urls.is_empty() {
        return page.to_owned();
    }
    let swap = |captures: &Captures, after: &str| {
        let whole = captures.get(0).map_or("", |all| all.as_str());
        let before = captures.get(1).map_or("", |before| before.as_str());
        let (value, quote) = match (captures.get(2), captures.get(3), captures.get(4)) {
            (Some(value), _, _) => (value.as_str(), "\""),
            (_, Some(value), _) => (value.as_str(), "'"),
            (_, _, Some(value)) => (value.as_str(), "\""),
            _ => return whole.to_owned(),
        };
        match urls.iter().find(|(path, _)| path == value) {
            Some((_, url)) => format!("{before}{quote}{url}{quote}{after}"),
            None => whole.to_owned(),
        }
    };
    let page = IMG_SRC.replace_all(page, |captures: &Captures| swap(captures, ""));
    let page = VIDEO_POSTER.replace_all(&page, |captures: &Captures| swap(captures, ""));
    CSS_URL
        .replace_all(&page, |captures: &Captures| {
            let after = captures.get(5).map_or("", |after| after.as_str());
            swap(captures, after)
        })
        .into_owned()
}

/// The user's interface and terminal typefaces as theme variables, then the
/// bundled faces they need inline: the frame's opaque origin can't load
/// Patterm's font files. System and custom families load by name.
pub async fn font_css(appearance: &AppearanceSettings, fonts: &Path) -> String {
    let sans = ui_family(appearance);
    let mono = terminal_family(appearance);
    let mut faces = Vec::new();
    for (family, weights) in [(&sans, SANS_WEIGHTS), (&mono, MONO_WEIGHTS)] {
        let Some((name, slug)) = bundled(family) else {
            continue;
        };
        let mut rules = Vec::new();
        for (subset, range) in SUBSETS {
            for weight in weights {
                let file = fonts
                    .join(&slug)
                    .join(format!("{slug}-{subset}-{weight}-normal.woff2"));
                let Ok(bytes) = tokio::fs::read(&file).await else {
                    continue;
                };
                let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                rules.push(format!(
                    "@font-face{{font-family:{};font-style:normal;font-display:block;font-weight:{weight};src:url(data:font/woff2;base64,{data}) format('woff2');unicode-range:{range}}}",
                    serde_json::to_string(&name).unwrap_or_default()
                ));
            }
        }
        if !rules.is_empty() {
            faces.push(rules.join("\n"));
        }
    }
    let clean = |family: &str| family.replace(['<', '>', '{', '}', ';', '\\'], "");
    let faces = faces.join("\n");
    format!(
        ":root{{--font-sans:{};--font-mono:{}}}{}",
        clean(&sans),
        clean(&mono),
        if faces.is_empty() {
            String::new()
        } else {
            format!("\n{faces}")
        }
    )
}

/// The first bundled family in a font stack, such as "JetBrains Mono"
/// behind an installed Nerd Font, with its slug.
fn bundled(family: &str) -> Option<(String, String)> {
    family.split(',').find_map(|part| {
        let name = part.trim();
        let name = name.strip_prefix(['"', '\'']).unwrap_or(name);
        let name = name.strip_suffix(['"', '\'']).unwrap_or(name);
        let slug = name
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-");
        BUNDLED
            .contains(&slug.as_str())
            .then(|| (name.to_owned(), slug))
    })
}

fn ui_family(appearance: &AppearanceSettings) -> String {
    let family = match appearance.ui_font.preset {
        UiFontPreset::Inter => DEFAULT_SANS,
        UiFontPreset::Geist => "Geist, ui-sans-serif, system-ui, sans-serif",
        UiFontPreset::FiraSans => "\"Fira Sans\", ui-sans-serif, system-ui, sans-serif",
        UiFontPreset::IbmPlexSans => "\"IBM Plex Sans\", ui-sans-serif, system-ui, sans-serif",
        UiFontPreset::System => "ui-sans-serif, system-ui, sans-serif",
        UiFontPreset::Custom => {
            let custom = appearance.ui_font.custom_family.as_str().trim();
            if custom.is_empty() {
                DEFAULT_SANS
            } else {
                custom
            }
        }
    };
    family.to_owned()
}

fn terminal_family(appearance: &AppearanceSettings) -> String {
    let family = match appearance.terminal_font.preset {
        TerminalFontPreset::JetbrainsNerd => DEFAULT_MONO,
        TerminalFontPreset::JetbrainsMono => {
            "\"JetBrains Mono\", ui-monospace, \"Cascadia Mono\", Consolas, monospace"
        }
        TerminalFontPreset::GeistMono => {
            "\"Geist Mono\", ui-monospace, SFMono-Regular, Menlo, \"Cascadia Mono\", Consolas, monospace"
        }
        TerminalFontPreset::FiraCode => {
            "\"Fira Code\", ui-monospace, \"Cascadia Mono\", Consolas, monospace"
        }
        TerminalFontPreset::Iosevka => {
            "\"Iosevka\", ui-monospace, \"Cascadia Mono\", Consolas, monospace"
        }
        TerminalFontPreset::IbmPlexMono => {
            "\"IBM Plex Mono\", ui-monospace, \"Cascadia Mono\", Consolas, monospace"
        }
        TerminalFontPreset::SourceCodePro => {
            "\"Source Code Pro\", ui-monospace, \"Cascadia Mono\", Consolas, monospace"
        }
        TerminalFontPreset::ComicMono => {
            "\"Comic Mono\", ui-monospace, \"Cascadia Mono\", Consolas, monospace"
        }
        TerminalFontPreset::SystemMono => {
            "ui-monospace, SFMono-Regular, Menlo, \"Cascadia Mono\", Consolas, monospace"
        }
        TerminalFontPreset::Custom => {
            let custom = appearance.terminal_font.custom_family.as_str().trim();
            if custom.is_empty() {
                DEFAULT_MONO
            } else {
                custom
            }
        }
    };
    family.to_owned()
}
