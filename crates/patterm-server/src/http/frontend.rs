//! Rune's web build, `/health`, and the frame agent pages run in.

use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse as _, Redirect, Response};
use patterm_protocol::figures::McpAppCsp;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::session::{session_state, validated_owner};
use crate::app::App;
use crate::config::ServerConfig;
use crate::figures::{is_sha256, mcp_apps};

pub const FIGURE_FRAME_PATH: &str = "/figure-frame";
pub const FIGURE_HOST_PATH: &str = "/figures/{sha256}";
pub const FIGURE_HOST_JS_PATH: &str = "/figure-host.js";
pub const MCP_APP_FRAME_PATH: &str = "/mcp-app-frame/{sha256}";
pub const MCP_APP_HOST_PATH: &str = "/mcp-apps/{sha256}";
pub const MCP_APP_HOST_JS_PATH: &str = "/mcp-app-host.js";

/// Where Rune was served beside the Vue client. Saved links and open tabs
/// still use it, so it redirects to the same page at `/`.
const FORMER_PATH: &str = "/experimental";

/// Agent pages are written into this document once the client sends them.
/// Its policy lets them run inline and CDN scripts; the sandbox gives the frame
/// an opaque origin, so a page can't reach Patterm's API, storage or window.
pub(crate) const FIGURE_FRAME_HTML: &str = include_str!("figure-frame.html");
/// No popups, and never `allow-same-origin`.
pub(crate) const FIGURE_FRAME_CSP: &str = "sandbox allow-scripts allow-forms; default-src * data: blob: 'unsafe-inline' 'unsafe-eval'; form-action 'none'; base-uri 'none'; frame-ancestors 'self'";
/// Standalone/embedded HTML Figure host page (`/figures/{sha256}`).
pub(crate) const FIGURE_HOST_HTML: &str = include_str!("figure-host.html");
/// Shared ES module implementing the HTML Figure host bridge.
pub(crate) const FIGURE_HOST_JS: &str = include_str!("figure-host.js");
/// Official MCP Apps sandbox proxy document loaded inside `/mcp-app-frame/{sha256}`.
pub(crate) const MCP_APP_SANDBOX_HTML: &str = include_str!("mcp-app-sandbox.html");
/// Standalone MCP App host page (`/mcp-apps/{sha256}`) for Desktop/Android & new tabs.
pub(crate) const MCP_APP_HOST_HTML: &str = include_str!("mcp-app-host.html");
/// Shared ES module implementing the MCP Apps `2026-01-26` host bridge.
pub(crate) const MCP_APP_HOST_JS: &str = include_str!("mcp-app-host.js");

#[derive(Deserialize)]
pub struct HostQuery {
    #[serde(default)]
    pub host: Option<String>,
}

/// Client pages, which all load `index.html`. Rune opens the page the address
/// names, or home when it has none.
static PAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/(?:settings|usage|feed|routines|bots|projects)(?:/|$)")
        .expect("the page pattern is valid")
});

#[derive(Serialize)]
pub struct Health {
    ready: bool,
}

pub async fn health(State(app): State<App>) -> Response {
    let ready = !app.lifecycle.stopping();
    let status = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    no_store((status, Json(Health { ready })).into_response())
}

pub async fn figure_frame() -> Response {
    let mut response = (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        FIGURE_FRAME_HTML,
    )
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(FIGURE_FRAME_CSP),
    );
    no_store(response)
}

/// Sandboxed opaque-origin iframe bootstrap for one stored MCP App. Enforces
/// the app's validated `_meta.ui.csp` allowlist via HTTP response header before
/// any guest byte is parsed.
pub async fn mcp_app_frame(
    State(app): State<App>,
    AxumPath(sha256): AxumPath<String>,
    Query(query): Query<HostQuery>,
    request: Request<Body>,
) -> Response {
    let cookies = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok());
    if !validated_owner(&app.access, cookies).signed_in {
        return super::error(StatusCode::UNAUTHORIZED, "Sign in to Patterm");
    }
    if !is_sha256(&sha256) {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    }
    let host = query
        .host
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty());
    let csp = match host {
        Some(peer) => crate::relay::client::mcp_app_csp(&app, peer, &sha256)
            .await
            .unwrap_or_default(),
        None => mcp_apps::stored(&app.db, &sha256)
            .await
            .ok()
            .flatten()
            .map(|stored| stored.csp)
            .unwrap_or_default(),
    };
    let header_value = mcp_apps::build_csp_header(&csp, &app.config.allowed_origins());
    let mut response = (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        MCP_APP_SANDBOX_HTML,
    )
        .into_response();
    let parsed_csp = HeaderValue::from_str(&header_value).unwrap_or_else(|_| {
        HeaderValue::from_str(&mcp_apps::build_csp_header(
            &McpAppCsp::default(),
            &app.config.allowed_origins(),
        ))
        .expect("default MCP App CSP is valid ASCII")
    });
    response
        .headers_mut()
        .insert(header::CONTENT_SECURITY_POLICY, parsed_csp);
    no_store(response)
}

/// Standalone/embedded HTML Figure host page (`/figures/{sha256}`).
pub async fn figure_host(
    State(app): State<App>,
    AxumPath(sha256): AxumPath<String>,
    request: Request<Body>,
) -> Response {
    let cookies = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok());
    if !validated_owner(&app.access, cookies).signed_in {
        return no_store(Redirect::to("/").into_response());
    }
    if !is_sha256(&sha256) {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    }
    no_store(
        (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            FIGURE_HOST_HTML,
        )
            .into_response(),
    )
}

/// Shared ES module for the HTML Figure host runtime (`/figure-host.js`).
pub async fn figure_host_js() -> Response {
    no_store(
        (
            [(
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            )],
            FIGURE_HOST_JS,
        )
            .into_response(),
    )
}

/// Standalone MCP App host page (`/mcp-apps/{sha256}`), opened from Native
/// Desktop/Android or in a new browser tab.
pub async fn mcp_app_host(
    State(app): State<App>,
    AxumPath(sha256): AxumPath<String>,
    request: Request<Body>,
) -> Response {
    let cookies = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok());
    if !validated_owner(&app.access, cookies).signed_in {
        return no_store(Redirect::to("/").into_response());
    }
    if !is_sha256(&sha256) {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    }
    no_store(
        (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            MCP_APP_HOST_HTML,
        )
            .into_response(),
    )
}

/// Shared MCP Apps host ES module (`/mcp-app-host.js`).
pub async fn mcp_app_host_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        MCP_APP_HOST_JS,
    )
        .into_response()
}

/// A file from Rune's web build, or for a client page its `index.html`, which
/// carries this browser's sign-in state so the page starts without asking.
pub async fn file(State(app): State<App>, request: Request<Body>) -> Response {
    let path = request.uri().path();
    if !matches!(*request.method(), Method::GET | Method::HEAD) || path.starts_with("/api/") {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    }
    if let Some(location) = former_location(path, request.uri().query()) {
        return no_store(Redirect::temporary(&location).into_response());
    }
    let Some(relative) = relative_path(path) else {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    };
    if let Some(body) = retired_vue_asset(&relative) {
        return no_store(([(header::CONTENT_TYPE, content_type(&relative))], body).into_response());
    }
    let Some(dir) = web_dir(&app.config) else {
        return web_missing();
    };
    let file = dir.join(&relative);
    if relative == Path::new("index.html") {
        let Ok(body) = tokio::fs::read(file).await else {
            return super::error(StatusCode::NOT_FOUND, "Not found");
        };
        let cookies = request
            .headers()
            .get(header::COOKIE)
            .and_then(|value| value.to_str().ok());
        let html = with_session(
            &String::from_utf8_lossy(&body),
            &session_json(&app, cookies),
        );
        return no_store(axum::response::Html(html).into_response());
    }

    // Hash the exact bytes off the async executor. A weak validator covers
    // both the original file and compressed responses from the middleware.
    let Ok(Ok((body, tag))) = tokio::task::spawn_blocking(move || {
        std::fs::read(file).map(|body| {
            let tag = format!(r#""{:x}""#, Sha256::digest(&body));
            (body, tag)
        })
    })
    .await
    else {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    };
    let unchanged = request
        .headers()
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|v| v == "*" || v.strip_prefix("W/").unwrap_or(v) == tag);
    let cache = [
        (header::ETAG, format!("W/{tag}")),
        (header::CACHE_CONTROL, "no-cache".to_owned()),
    ];
    if unchanged {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    (
        cache,
        [(header::CONTENT_TYPE, content_type(&relative))],
        body,
    )
        .into_response()
}

/// Where a path under [`FORMER_PATH`] is now, with its query. Browsers keep
/// the fragment themselves. Extra slashes go, or `//host` would leave the app.
fn former_location(path: &str, query: Option<&str>) -> Option<String> {
    let rest = path.strip_prefix(FORMER_PATH)?;
    if !(rest.is_empty() || rest.starts_with('/')) {
        return None;
    }
    let page = rest.trim_start_matches(['/', '\\']);
    let query = query.map(|query| format!("?{query}")).unwrap_or_default();
    Some(format!("/{page}{query}"))
}

/// What a Vue page left open across the update gets for the scripts and styles
/// it loads as it goes: a reload, which opens Rune. Vite gives up on a page
/// whose stylesheet fails, before running its script, so that one is empty.
/// Rune has no `assets` directory.
fn retired_vue_asset(relative: &Path) -> Option<&'static str> {
    if !relative.starts_with("assets") {
        return None;
    }
    match relative.extension()?.to_str()? {
        "js" => Some("location.reload();"),
        "css" => Some(""),
        _ => None,
    }
}

/// The browser's sign-in state as JSON, from its cookies.
fn session_json(app: &App, cookies: Option<&str>) -> String {
    let session = session_state(&app.access, &app.config, cookies);
    serde_json::to_string(&session).unwrap_or_default()
}

/// A 404 that explains how to build Rune, instead of a blank page.
fn web_missing() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        WEB_MISSING,
    )
        .into_response()
}

const WEB_MISSING: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Patterm</title></head>\
     <body style=\"font-family:system-ui,sans-serif;max-width:42rem;margin:4rem auto;padding:0 1rem\">\
     <h1>The web client isn’t built</h1>\
     <p>Build it, then reload:</p>\
     <pre>bash ui/scripts/build-web.sh</pre>\
     <p>Patterm looks in <code>PATTERM_RENDERER_DIR</code>, the install’s \
     <code>dist/renderer</code>, then the checkout’s <code>ui/target/web</code>.</p></body></html>";

/// The directory holding Rune's web build, if there is one: the configured
/// one, the install's, or a source checkout's `ui/target/web`. A configured
/// one can still hold the Vue build it was set for.
fn web_dir(config: &ServerConfig) -> Option<PathBuf> {
    [
        config.renderer_dir.clone(),
        config.app_root.join("dist/renderer"),
        config.app_root.join("ui/target/web"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/target/web"),
    ]
    .into_iter()
    .find(|dir| is_web_build(dir))
}

/// Whether `dir` holds Rune. In a checkout `dist/renderer` can hold the Vue
/// build that Electron uses, which has an `index.html` but no `app_bg.wasm`.
fn is_web_build(dir: &Path) -> bool {
    ["index.html", "app_bg.wasm"]
        .iter()
        .all(|file| dir.join(file).is_file())
}

/// The file a URL path names inside the build, or `None` for a path that
/// would leave it.
fn relative_path(path: &str) -> Option<PathBuf> {
    let decoded = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    if PAGE.is_match(&decoded) {
        return Some(PathBuf::from("index.html"));
    }
    safe_relative(&decoded)
}

/// A decoded relative path that stays inside its bundle: empty means the
/// bundle's `index.html`, and no component may be `..`, a root or a prefix.
fn safe_relative(decoded: &str) -> Option<PathBuf> {
    if decoded.contains('\0') {
        return None;
    }
    let relative = Path::new(decoded.trim_start_matches('/'));
    if relative.as_os_str().is_empty() {
        return Some(PathBuf::from("index.html"));
    }
    if !relative
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    Some(relative.to_path_buf())
}

/// The page with this browser's session in it.
fn with_session(index: &str, session: &str) -> String {
    let escaped = session
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;");
    let meta = format!(r#"<meta name="patterm-session" content="{escaped}" />"#);
    if index.contains("</head>") {
        index.replacen("</head>", &format!("{meta}</head>"), 1)
    } else {
        format!("{meta}{index}")
    }
}

fn content_type(file: &Path) -> &'static str {
    match file.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ico") => "image/x-icon",
        Some("webmanifest") => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_carries_its_session_escaped() {
        let page = with_session("<html><head></head><body></body></html>", r#"{"a":"<&"}"#);
        assert!(
            page.contains(
                r#"<meta name="patterm-session" content="{&quot;a&quot;:&quot;&lt;&amp;&quot;}" /></head>"#
            ),
            "{page}"
        );
    }

    #[test]
    fn static_paths_stay_inside_the_bundle() {
        for (path, file) in [
            ("/", "index.html"),
            ("/app.js", "app.js"),
            ("/app_bg.wasm", "app_bg.wasm"),
            ("/icons/icon-192.png", "icons/icon-192.png"),
            ("/projects", "index.html"),
            ("/projects/p/todos/t", "index.html"),
            // Vue pages Rune has no match for, which it opens at home.
            ("/projects/p/launches/l", "index.html"),
            ("/routines/log", "index.html"),
            ("/projectsque/app.js", "projectsque/app.js"),
        ] {
            assert_eq!(relative_path(path), Some(PathBuf::from(file)), "{path}");
        }
    }

    #[test]
    fn paths_refuse_to_escape_the_bundle() {
        for path in [
            "/../secret",
            "/%2e%2e/secret",
            "/..%2fsecret",
            "/%2e%2e%2fsecret",
            "/foo/../../secret",
            "/%00secret",
        ] {
            assert_eq!(relative_path(path), None, "{path} must be rejected");
        }
    }

    #[test]
    fn former_links_open_the_same_page_and_never_another_site() {
        for (path, query, location) in [
            ("/experimental", None, "/"),
            ("/experimental/", None, "/"),
            (
                "/experimental/projects/p/agents/a",
                None,
                "/projects/p/agents/a",
            ),
            (
                "/experimental/settings",
                Some("tab=figures"),
                "/settings?tab=figures",
            ),
            ("/experimental//evil.example/x", None, "/evil.example/x"),
            ("/experimental/\\evil.example", None, "/evil.example"),
        ] {
            assert_eq!(
                former_location(path, query).as_deref(),
                Some(location),
                "{path}"
            );
        }
        assert_eq!(former_location("/experimentalised/app.js", None), None);
    }

    #[test]
    fn content_types_cover_the_wasm_bundle() {
        for (file, kind) in [
            ("app_bg.wasm", "application/wasm"),
            ("app.js", "text/javascript; charset=utf-8"),
            ("sw.js", "text/javascript; charset=utf-8"),
            ("index.html", "text/html; charset=utf-8"),
            ("manifest.webmanifest", "application/manifest+json"),
        ] {
            assert_eq!(content_type(Path::new(file)), kind);
        }
    }

    #[test]
    fn a_missing_bundle_explains_how_to_build_it() {
        assert!(WEB_MISSING.contains("ui/scripts/build-web.sh"));
    }

    #[test]
    fn a_vue_build_is_not_the_web_client() {
        let bundle = tempfile::tempdir().expect("the bundle directory");
        std::fs::write(bundle.path().join("index.html"), "<!doctype html>").expect("the index");
        assert!(!is_web_build(bundle.path()));
        std::fs::write(bundle.path().join("app_bg.wasm"), "").expect("the client");
        assert!(is_web_build(bundle.path()));
    }
}
