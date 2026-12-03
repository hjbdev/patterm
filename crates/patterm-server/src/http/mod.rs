//! HTTP: Patterm's request guard, the routes, and their handlers.
//!
//! `/api` routes run in Laravel's `api` group, so every error, including a
//! refused body, renders as `{ "message": ... }`. The other routes (`/health`,
//! `/figure-frame` and the client's files) carry no group.

mod body;
mod frontend;
mod session;
mod settings;

use axum::http::{HeaderValue, Method, StatusCode, header};
use laravel::container::Inject;
use laravel::http::{Next, Request, Response, middleware};
use laravel::routing::Router;
use patterm_protocol::error::ApiError;

use crate::access::ServerAccess;
use crate::config::ServerConfig;

pub use body::ApiJson;

/// The client's own policy. The figure frame sets a looser one of its own.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

pub fn routes(route: &mut Router) {
    route.get("/health", frontend::health);
    route.get(frontend::FIGURE_FRAME_PATH, frontend::figure_frame);
    route.fallback(frontend::file);
}

/// Mounted under `/api`.
pub fn api_routes(route: &mut Router) {
    route.get("/session", session::show);
    route.post("/login", session::login);
    route.post("/logout", session::logout);
    route.middleware(require_sign_in).group(|route| {
        route.post("/access/password", session::change_password);
        settings::routes(route);
    });
}

/// Refuses requests from other sites and hosts, and adds Patterm's security
/// headers to every response. It runs before any other middleware.
#[middleware]
pub async fn guard(
    config: Inject<ServerConfig>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    if !allowed(&config, &request) {
        return Ok(error(
            StatusCode::FORBIDDEN,
            "Request origin is not allowed",
        ));
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(CONTENT_SECURITY_POLICY));
    Ok(response)
}

/// Every `/api` route but sign-in needs a signed-in browser once a password
/// is set.
#[middleware]
pub async fn require_sign_in(
    access: Inject<ServerAccess>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    if !access.allows(request.header(header::COOKIE)) {
        return Err(laravel::abort_with(
            StatusCode::UNAUTHORIZED,
            "Sign in to Patterm",
        ));
    }
    Ok(next.run(request).await)
}

fn allowed(config: &ServerConfig, request: &Request) -> bool {
    let origins = config.allowed_origins();
    let origin = request.header(header::ORIGIN);
    let writes = !matches!(*request.method(), Method::GET | Method::HEAD);
    let origin_ok = match origin {
        Some(origin) => origins.iter().any(|allowed| allowed == origin),
        None => !writes,
    };
    allowed_host(config, request, &origins)
        && origin_ok
        && (request.header("sec-fetch-site") != Some("cross-site") || top_level_navigation(request))
}

fn allowed_host(config: &ServerConfig, request: &Request, origins: &[String]) -> bool {
    let host = request.header(header::HOST).unwrap_or_default();
    if !origins
        .iter()
        .any(|origin| crate::config::host_of(origin) == host)
    {
        return false;
    }
    // Tailscale Funnel would reach Patterm from the public internet.
    if request.header("tailscale-funnel-request").is_some() {
        return false;
    }
    // Tailscale Serve sets this header for tailnet users and replaces any
    // value the client sent. Tagged devices send none, so only a login that
    // names someone else is refused; the tailnet policy or a password
    // decides the rest.
    let public_name = crate::config::hostname(config.public_host());
    let via_public_origin =
        host == config.public_host() && !matches!(public_name, "localhost" | "127.0.0.1");
    match (&config.owner_login, request.header("tailscale-user-login")) {
        (Some(owner), Some(login)) if via_public_origin => login == owner,
        _ => true,
    }
}

/// Android launches installed web apps with a cross-site navigation, so page
/// loads are allowed but nothing else.
fn top_level_navigation(request: &Request) -> bool {
    matches!(*request.method(), Method::GET | Method::HEAD)
        && request.header("sec-fetch-mode") == Some("navigate")
        && !matches!(request.header("sec-fetch-dest"), Some("object" | "embed"))
}

/// A JSON error in the shape Laravel renders for `/api` routes, for
/// responses outside them.
fn error(status: StatusCode, message: &str) -> Response {
    let mut response = Response::new(laravel::http::Json(ApiError {
        message: message.to_owned(),
    }))
    .with_status(status);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
