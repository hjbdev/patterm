//! The Vue client's files, `/health`, and the frame agent pages run in.

use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use axum::Json;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse as _, Redirect, Response};
use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::session::session_state;
use crate::app::App;
use crate::config::ServerConfig;

pub const FIGURE_FRAME_PATH: &str = "/figure-frame";

/// Where the experimental Rune WASM client is mounted. It is deliberately
/// separate from the Vue client's routes so the two can be compared side by
/// side and the experimental build can never shadow a real page.
pub const EXPERIMENTAL_UI_PATH: &str = "/experimental";
/// Overrides where [`experimental_dir`] looks for the built bundle.
pub const EXPERIMENTAL_UI_ENV: &str = "PATTERM_EXPERIMENTAL_UI_DIR";

/// Agent pages are written into this document once the client sends them.
/// Its policy lets them run inline and CDN scripts; the sandbox gives the frame
/// an opaque origin, so a page can't reach Patterm's API, storage or window.
pub(crate) const FIGURE_FRAME_HTML: &str = include_str!("figure-frame.html");
/// No popups, and never `allow-same-origin`.
pub(crate) const FIGURE_FRAME_CSP: &str = "sandbox allow-scripts allow-forms; default-src * data: blob: 'unsafe-inline' 'unsafe-eval'; form-action 'none'; base-uri 'none'; frame-ancestors 'self'";

/// Client routes, which all load `index.html`.
static PAGE: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        r"^/(?:settings|usage|feed|routines(?:/log)?|bots/[^/]+)/?$",
        r"^/projects(?:/[^/]+(?:/(?:worktrees|history|media|library|(?:todos|scratchpads)(?:/[^/]+)?|processes/[^/]+|bots/[^/]+|agents/[^/]+(?:/diffs)?|new))?)?/?$",
    ]
    .map(|pattern| Regex::new(pattern).expect("the page patterns are valid"))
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

/// A file from the client's build. Client routes load `index.html`, which
/// carries this browser's sign-in state so the page starts without asking.
///
/// Paths under [`EXPERIMENTAL_UI_PATH`] serve the separate Rune WASM bundle
/// instead, leaving every Vue route and file untouched.
pub async fn file(State(app): State<App>, request: Request<Body>) -> Response {
    let path = request.uri().path();
    if !matches!(*request.method(), Method::GET | Method::HEAD) || path.starts_with("/api/") {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    }
    let cookies = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if path == EXPERIMENTAL_UI_PATH {
        return Redirect::temporary(&format!("{EXPERIMENTAL_UI_PATH}/")).into_response();
    }
    if path.starts_with(&format!("{EXPERIMENTAL_UI_PATH}/")) {
        return experimental_file(app.clone(), cookies.as_deref(), path, request.headers()).await;
    }
    let Some(relative) = relative_path(path) else {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    };
    let Ok(body) = tokio::fs::read(app.config.renderer_dir.join(&relative)).await else {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    };
    let body = if relative == Path::new("index.html") {
        with_session(
            &String::from_utf8_lossy(&body),
            &session_json(&app, cookies.as_deref()),
        )
        .into_bytes()
    } else {
        body
    };
    let cache = if relative.starts_with("assets") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [
            (header::CONTENT_TYPE, content_type(&relative)),
            (header::CACHE_CONTROL, cache),
        ],
        body,
    )
        .into_response()
}

/// Serves one file from the experimental Rune bundle, or a clean hint when it
/// has not been built. Revalidate assets by content across bundle updates.
async fn experimental_file(
    app: App,
    cookies: Option<&str>,
    path: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    let Some(relative) = experimental_relative(path) else {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    };
    let Some(dir) = experimental_dir(&app.config) else {
        return experimental_missing();
    };
    let file = dir.join(&relative);
    if relative == Path::new("index.html") {
        let Ok(body) = tokio::fs::read(file).await else {
            return super::error(StatusCode::NOT_FOUND, "Not found");
        };
        // A page's address has more segments, so its links can't be relative.
        let index = String::from_utf8_lossy(&body)
            .replace(r#"src="./"#, &format!(r#"src="{EXPERIMENTAL_UI_PATH}/"#));
        let html = with_session_relative(&index, &session_json(&app, cookies));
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
    let unchanged = headers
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

/// The browser's sign-in state as JSON, from its cookies.
fn session_json(app: &App, cookies: Option<&str>) -> String {
    let session = session_state(&app.access, &app.config, cookies);
    serde_json::to_string(&session).unwrap_or_default()
}

/// A 404 that explains how to build the experimental bundle instead of
/// leaving a blank page or a panic.
fn experimental_missing() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        experimental_missing_message(),
    )
        .into_response()
}

fn experimental_missing_message() -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Patterm experimental UI</title></head>\
         <body style=\"font-family:system-ui,sans-serif;max-width:42rem;margin:4rem auto;padding:0 1rem\">\
         <h1>Experimental UI not built</h1>\
         <p>The Rune WASM bundle is not available. Build it, then reload:</p>\
         <pre>bash ui/scripts/build-web.sh</pre>\
         <p>Patterm looks for it at <code>${{{EXPERIMENTAL_UI_ENV}}}</code>, \
         <code>&lt;renderer_dir&gt;/../experimental</code>, or the checkout's \
         <code>ui/target/web</code>.</p></body></html>"
    )
}

/// The directory holding the built Rune bundle, if one exists.
///
/// `PATTERM_EXPERIMENTAL_UI_DIR` wins, then a sibling of the Vue build, then
/// the source checkout's `ui/target/web`.
fn experimental_dir(config: &ServerConfig) -> Option<PathBuf> {
    let from_env = std::env::var_os(EXPERIMENTAL_UI_ENV)
        .map(PathBuf::from)
        .filter(|dir| !dir.as_os_str().is_empty());
    let candidates = [
        config.renderer_dir.join("../experimental"),
        config.renderer_dir.join("experimental"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/target/web"),
        config.app_root.join("ui/target/web"),
    ];
    resolve_experimental_dir(from_env, candidates)
}

/// Picks the first candidate that holds a bundle's `index.html`.
fn resolve_experimental_dir(
    from_env: Option<PathBuf>,
    candidates: impl IntoIterator<Item = PathBuf>,
) -> Option<PathBuf> {
    from_env
        .into_iter()
        .chain(candidates)
        .find(|dir| dir.join("index.html").is_file())
}

/// The file a path under [`EXPERIMENTAL_UI_PATH`] names inside the bundle, or
/// `None` for a path that would leave it.
fn experimental_relative(path: &str) -> Option<PathBuf> {
    let rest = path.strip_prefix(EXPERIMENTAL_UI_PATH)?;
    if !(rest.is_empty() || rest.starts_with('/')) {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(rest)
        .decode_utf8()
        .ok()?;
    if PAGE.iter().any(|page| page.is_match(&decoded)) {
        return Some(PathBuf::from("index.html"));
    }
    safe_relative(&decoded)
}

/// The file a URL path names inside the build, or `None` for a path that
/// would leave it.
fn relative_path(path: &str) -> Option<PathBuf> {
    let decoded = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    if PAGE.iter().any(|page| page.is_match(&decoded)) {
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

/// The Vue build's index, whose links are made absolute because a
/// TypeScript-served or Electron page has no route prefix.
fn with_session(index: &str, session: &str) -> String {
    let absolute = index
        .replace(r#"src="./"#, r#"src="/"#)
        .replace(r#"href="./"#, r#"href="/"#);
    with_session_relative(&absolute, session)
}

/// Adds the browser's session marker and the typed-API marker to any index,
/// leaving its own relative URLs alone.
fn with_session_relative(index: &str, session: &str) -> String {
    let escaped = session
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;");
    let meta = format!(r#"<meta name="patterm-session" content="{escaped}" />"#);
    // The rendered client uses typed routes only where this Rust server
    // serves it; a TypeScript-served or Electron page has no such marker.
    let typed_api = r#"<meta name="patterm-typed-api" content="1" />"#;
    if index.contains("</head>") {
        index.replacen("</head>", &format!("{typed_api}{meta}</head>"), 1)
    } else {
        format!("{typed_api}{meta}{index}")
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
    fn the_rust_page_advertises_the_typed_api_beside_its_session() {
        let page = with_session(
            "<html><head></head><body></body></html>",
            r#"{"password_set":false,"signed_in":true,"tailnet":false}"#,
        );
        assert!(
            page.contains(r#"<meta name="patterm-typed-api" content="1" />"#),
            "{page}"
        );
        assert!(
            page.contains(r#"<meta name="patterm-session" content="{"#),
            "{page}"
        );
    }

    #[test]
    fn experimental_static_paths_stay_inside_the_bundle() {
        assert_eq!(
            experimental_relative("/experimental/"),
            Some(PathBuf::from("index.html"))
        );
        assert_eq!(
            experimental_relative("/experimental"),
            Some(PathBuf::from("index.html"))
        );
        assert_eq!(
            experimental_relative("/experimental/app.js"),
            Some(PathBuf::from("app.js"))
        );
        assert_eq!(
            experimental_relative("/experimental/app_bg.wasm"),
            Some(PathBuf::from("app_bg.wasm"))
        );
        assert_eq!(
            experimental_relative("/experimental/projects/p/todos/t"),
            Some(PathBuf::from("index.html"))
        );
        assert_eq!(experimental_relative("/experimentalised/app.js"), None);
    }

    #[test]
    fn experimental_paths_refuse_to_escape_the_bundle() {
        for path in [
            "/experimental/../secret",
            "/experimental/%2e%2e/secret",
            "/experimental/..%2fsecret",
            "/experimental/%2e%2e%2fsecret",
            "/experimental/foo/../../secret",
            "/experimental/%00secret",
        ] {
            assert_eq!(experimental_relative(path), None, "{path} must be rejected");
        }
    }

    #[test]
    fn experimental_content_types_cover_the_wasm_bundle() {
        assert_eq!(content_type(Path::new("app_bg.wasm")), "application/wasm");
        assert_eq!(
            content_type(Path::new("app.js")),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            content_type(Path::new("index.html")),
            "text/html; charset=utf-8"
        );
    }

    #[test]
    fn experimental_index_keeps_relative_asset_urls() {
        let page = with_session_relative(
            r#"<html><head></head><body><script type="module" src="./app.js"></script></body></html>"#,
            "{}",
        );
        assert!(page.contains(r#"src="./app.js""#), "{page}");
        assert!(page.contains(r#"<meta name="patterm-session""#), "{page}");
    }

    #[test]
    fn missing_experimental_bundle_explains_how_to_build_it() {
        let message = experimental_missing_message();
        assert!(message.contains("ui/scripts/build-web.sh"), "{message}");
        assert!(message.contains(EXPERIMENTAL_UI_ENV), "{message}");
    }

    #[test]
    fn experimental_dir_prefers_an_existing_bundle() {
        let suffix = std::process::id();
        let bundle = std::env::temp_dir().join(format!("patterm-exp-bundle-{suffix}"));
        let empty = std::env::temp_dir().join(format!("patterm-exp-empty-{suffix}"));
        std::fs::create_dir_all(&bundle).expect("the bundle directory");
        std::fs::write(bundle.join("index.html"), "<!doctype html>").expect("the index");
        let missing = bundle.join("missing");

        assert_eq!(
            resolve_experimental_dir(Some(bundle.clone()), std::iter::empty()),
            Some(bundle.clone())
        );
        assert_eq!(
            resolve_experimental_dir(Some(empty.clone()), [bundle.clone()]),
            Some(bundle.clone())
        );
        assert_eq!(
            resolve_experimental_dir(Some(missing), [empty]),
            None,
            "a directory without index.html is not a bundle"
        );

        std::fs::remove_dir_all(&bundle).expect("the bundle cleanup");
    }
}
