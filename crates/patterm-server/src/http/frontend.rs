//! The Vue client's files, `/health`, and the frame agent pages run in.

use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use axum::Json;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use regex::Regex;
use serde::Serialize;

use super::session::session_state;
use crate::app::App;

pub const FIGURE_FRAME_PATH: &str = "/figure-frame";

/// Agent pages are written into this document once the client sends them.
/// Its policy lets them run inline and CDN scripts; the sandbox gives the frame
/// an opaque origin, so a page can't reach Patterm's API, storage or window.
pub(crate) const FIGURE_FRAME_HTML: &str = include_str!("figure-frame.html");
/// No popups, and never `allow-same-origin`.
pub(crate) const FIGURE_FRAME_CSP: &str = "sandbox allow-scripts allow-forms; default-src * data: blob: 'unsafe-inline' 'unsafe-eval'; form-action 'none'; base-uri 'none'; frame-ancestors 'self'";

/// Client routes, which all load `index.html`.
static PAGE: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        r"^/(?:settings|usage|routines(?:/log)?|bots/[^/]+)/?$",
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
pub async fn file(State(app): State<App>, request: Request<Body>) -> Response {
    let path = request.uri().path();
    if !matches!(*request.method(), Method::GET | Method::HEAD) || path.starts_with("/api/") {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    }
    let Some(relative) = relative_path(path) else {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    };
    let Ok(body) = tokio::fs::read(app.config.renderer_dir.join(&relative)).await else {
        return super::error(StatusCode::NOT_FOUND, "Not found");
    };
    let body = if relative == Path::new("index.html") {
        let cookies = request
            .headers()
            .get(header::COOKIE)
            .and_then(|value| value.to_str().ok());
        let session = session_state(&app.access, &app.config, cookies);
        with_session(
            &String::from_utf8_lossy(&body),
            &serde_json::to_string(&session).unwrap_or_default(),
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

/// The file a URL path names inside the build, or `None` for a path that
/// would leave it.
fn relative_path(path: &str) -> Option<PathBuf> {
    let decoded = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    if PAGE.iter().any(|page| page.is_match(&decoded)) {
        return Some(PathBuf::from("index.html"));
    }
    let relative = Path::new(decoded.trim_start_matches('/'));
    if relative.as_os_str().is_empty() {
        return Some(PathBuf::from("index.html"));
    }
    if decoded.contains('\0')
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    Some(relative.to_path_buf())
}

fn with_session(index: &str, session: &str) -> String {
    let escaped = session
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;");
    let meta = format!(r#"<meta name="patterm-session" content="{escaped}" />"#);
    // The rendered client uses typed routes only where this Rust server
    // serves it; a TypeScript-served or Electron page has no such marker.
    let typed_api = r#"<meta name="patterm-typed-api" content="1" />"#;
    // The build links its files relatively, as Electron's file protocol needs.
    index
        .replace(r#"src="./"#, r#"src="/"#)
        .replace(r#"href="./"#, r#"href="/"#)
        .replacen("</head>", &format!("{typed_api}{meta}</head>"), 1)
}

fn content_type(file: &Path) -> &'static str {
    match file.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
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
}
