//! HTTP: Patterm's request guard, the routes, and their handlers.
//!
//! `/api` routes run in Laravel's `api` group, so every error, including a
//! refused body, renders as `{ "message": ... }`. The other routes (`/health`,
//! `/figure-frame` and the client's files) carry no group.

mod agent_files;
mod agents;
mod body;
mod bots;
pub(crate) mod browser;
mod context;
mod events;
mod figures;
pub(crate) mod frontend;
mod harnesses;
mod history;
mod hosts;
mod mcp_servers;
mod notifications;
mod palette;
mod peer;
mod processes;
mod projects;
mod remote;
mod routines;
mod search;
mod secrets;
mod semantic;
mod session;
mod settings;
mod telemetry;
mod timers;
mod updates;
mod uploads;
mod usage;
mod workbench;
mod worktrees;

use std::sync::atomic::{AtomicUsize, Ordering};

use axum::http::{HeaderValue, Method, StatusCode, header};
use laravel::container::Inject;
use laravel::http::{Next, Request, Response, middleware};
use laravel::routing::Router;
use laravel::session::{Session, StartSession};
use patterm_protocol::error::ApiError;

use crate::access::ServerAccess;
use crate::config::ServerConfig;

/// The browser cookie Laravel's session middleware reads and writes.
pub(crate) const SESSION_COOKIE: &str = "patterm_session";

pub use body::{ApiJson, ApiQuery, PeerRelayed};
pub use events::send_data_changes;

/// The client's own policy. The figure frame sets a looser one of its own.
/// Requests handled at once. A page load fetches about 40 script chunks
/// together, so files get their own, larger bound; sharing one turned a cold
/// first load into 503s.
const MAX_API_REQUESTS: usize = 32;
const MAX_FILE_REQUESTS: usize = 128;

const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

pub fn routes(route: &mut Router) {
    route.get("/health", frontend::health);
    route.get(frontend::FIGURE_FRAME_PATH, frontend::figure_frame);
    route.get(patterm_mcp_client::CALLBACK_PATH, mcp_servers::callback);
    // Only a page reads the session for its sign-in meta; assets don't.
    route.fallback(frontend::file).middleware(owner_session);
}

/// Mounted under `/api`.
pub fn api_routes(route: &mut Router) {
    // A sign-in must create a session, even on a first visit with no cookie.
    route
        .get("/session", session::show)
        .middleware(owner_session);
    // The password is checked before a session starts, so a refused login
    // writes no session row and sends no cookie.
    route
        .post("/login", session::login)
        .middleware(session::login_session);
    route
        .post("/logout", session::logout)
        .middleware(owner_session);
    // Changing a password changes the session too, and may be the first one.
    route
        .post("/access/password", session::change_password)
        .middleware(session::change_password_session)
        .middleware(require_sign_in)
        .middleware(telemetry::count_route);
    // Peer pairing and links authenticate as a host, never as a browser.
    peer::routes(route);
    route
        .middleware(owner_session)
        .middleware(require_sign_in)
        .middleware(telemetry::count_route)
        .group(|route| {
            route.get("/events", events::connect);
            remote::routes(route);
            // Owner-local: the model and index never leave this host.
            semantic::routes(route);
            hosts::routes(route);
            uploads::routes(route);
            // A request naming a paired host's record runs there
            // (`relay::allowlist::ROUTES` only).
            route
                .middleware(crate::relay::client::routes)
                .group(|route| {
                    bots::routes(route);
                    browser::routes(route);
                    updates::routes(route);
                    settings::routes(route);
                    agents::routes(route);
                    agent_files::routes(route);
                    projects::routes(route);
                    history::routes(route);
                    processes::routes(route);
                    workbench::routes(route);
                    palette::routes(route);
                    notifications::routes(route);
                    worktrees::routes(route);
                    context::routes(route);
                    timers::routes(route);
                    routines::routes(route);
                    harnesses::routes(route);
                    search::routes(route);
                    figures::routes(route);
                    secrets::routes(route);
                    mcp_servers::routes(route);
                    usage::routes(route);
                    telemetry::routes(route);
                });
        });
}

/// Starts Laravel's session for the requests that can use one: a page or API
/// request carrying the browser's cookie while a password is set. Assets,
/// passwordless local mode, and a paired host's authenticated `client.api`
/// request do no session work.
#[middleware]
pub async fn owner_session(
    access: Inject<ServerAccess>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let app_path = request.path().starts_with("/api/");
    let uses_session = access.password_set()
        && request
            .extension::<crate::relay::serve::Relayed>()
            .is_none()
        && request
            .cookie(SESSION_COOKIE)
            .is_some_and(|value| session::plausible_session_id(&value))
        && (app_path || frontend::is_page(request.path()));
    if !uses_session {
        return Ok(next.run(request).await);
    }
    let mut response = StartSession.handle(request, next).await?;
    // An ordinary request must not refresh or replace the browser's cookie:
    // a slow one could overwrite the new cookie a password change just sent.
    if response
        .extensions()
        .get::<session::KeepSessionCookie>()
        .is_none()
    {
        session::strip_session_cookie(&mut response);
    }
    Ok(response)
}

/// Requests in flight, against [`MAX_API_REQUESTS`] and [`MAX_FILE_REQUESTS`].
#[derive(Debug, Default)]
pub struct InFlight {
    api: AtomicUsize,
    files: AtomicUsize,
}

/// Answers 503 past the bounds, before any other work. It runs first.
#[middleware]
pub async fn limit(
    in_flight: Inject<InFlight>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let path = request.uri().path();
    let (count, max) = if path.starts_with("/api/") || path.starts_with("/oauth/") {
        (&in_flight.api, MAX_API_REQUESTS)
    } else {
        (&in_flight.files, MAX_FILE_REQUESTS)
    };
    // Given back on drop, so a client that leaves mid-request frees its place.
    let Some(_slot) = Slot::take(count, max) else {
        return Ok(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Patterm is busy; try again",
        ));
    };
    Ok(next.run(request).await)
}

struct Slot<'a>(&'a AtomicUsize);

impl<'a> Slot<'a> {
    fn take(count: &'a AtomicUsize, max: usize) -> Option<Self> {
        count
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |taken| {
                (taken < max).then_some(taken + 1)
            })
            .ok()
            .map(|_| Self(count))
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Refuses requests from other sites and hosts, and adds Patterm's security
/// headers to every response. It runs before any other middleware.
#[middleware]
pub async fn guard(
    config: Inject<ServerConfig>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let path = request.uri().path();
    if path == crate::pairing::PEER_PAIR_PATH || path == crate::pairing::PEER_LINK_PATH {
        // Another host, not a browser: no Origin and no fetch metadata.
        if !allowed_peer(&config, &request) {
            let mut response = Response::new(laravel::http::Json(
                serde_json::json!({ "error": "Request origin is not allowed" }),
            ))
            .with_status(StatusCode::FORBIDDEN);
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return Ok(response);
        }
    } else if !allowed(&config, &request) {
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
    mut request: Request,
    next: Next,
) -> laravel::Result<Response> {
    // `client.api` from a paired host, which its link authenticated. The
    // peer link is separate from browser sessions and never routes onward.
    let relayed = request
        .extension::<crate::relay::serve::Relayed>()
        .is_some();
    let auth = session::validated_owner(&access, request.extension::<Session>());
    if !relayed && !access.allows(auth.signed_in) {
        return Err(laravel::abort_with(
            StatusCode::UNAUTHORIZED,
            "Sign in to Patterm",
        ));
    }
    if !relayed {
        // The exact generation checked here, for a WebSocket's admission.
        request.extensions_mut().insert(auth);
    }
    Ok(next.run(request).await)
}

fn allowed(config: &ServerConfig, request: &Request) -> bool {
    let origins = config.allowed_origins();
    let origin = request.header(header::ORIGIN);
    // A WebSocket upgrade is a GET, but its requests write.
    let writes = !matches!(*request.method(), Method::GET | Method::HEAD)
        || request.header(header::UPGRADE).is_some();
    let origin_ok = match origin {
        Some(origin) => origins.iter().any(|allowed| allowed == origin),
        None => !writes,
    };
    allowed_host(config, request, &origins)
        && origin_ok
        && (request.header("sec-fetch-site") != Some("cross-site") || top_level_navigation(request))
}

fn allowed_peer(config: &ServerConfig, request: &Request) -> bool {
    allowed_host(config, request, &config.allowed_origins())
        && request.header(header::ORIGIN).is_none()
        && request.header("sec-fetch-site").is_none()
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use std::net::Ipv4Addr;
    use std::path::PathBuf;

    fn config(port: u16, origin: &str) -> ServerConfig {
        ServerConfig {
            data_dir: PathBuf::from("/tmp/data"),
            port,
            public_origin: origin.to_owned(),
            owner_login: None,
            renderer_dir: PathBuf::from("/tmp/renderer"),
            listen: vec![Ipv4Addr::LOCALHOST.into()],
            host_binary: PathBuf::from("/tmp/patterm-host"),
            mcp_binary: PathBuf::from("/tmp/patterm-mcp"),
            origin_from_env: false,
            supervised: false,
            app_root: PathBuf::from("/tmp/app"),
            browser_idle_retire: None,
            service_data_dir: false,
            history_home: crate::history::HistoryHome::Isolated(PathBuf::from("/tmp/history-home")),
        }
    }

    fn request(host: &str, origin: Option<&str>) -> Request {
        let mut builder = axum::http::Request::builder()
            .method(Method::GET)
            .uri("/")
            .header(header::HOST, host);
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        Request::from_http(builder.body(Body::empty()).expect("the request"))
    }

    #[test]
    fn port_80_accepts_browser_portless_host_and_origin() {
        let config = config(80, "http://127.0.0.1");
        assert!(allowed(
            &config,
            &request("127.0.0.1", Some("http://127.0.0.1"))
        ));
        assert!(allowed(
            &config,
            &request("localhost", Some("http://localhost"))
        ));
        assert!(!allowed(
            &config,
            &request("127.0.0.1:80", Some("http://127.0.0.1:80"))
        ));
    }

    #[test]
    fn other_ports_keep_the_strict_host_and_origin() {
        let config = config(9876, "http://127.0.0.1:9876");
        assert!(allowed(
            &config,
            &request("127.0.0.1:9876", Some("http://127.0.0.1:9876"))
        ));
        assert!(!allowed(
            &config,
            &request("127.0.0.1", Some("http://127.0.0.1"))
        ));
    }
}
