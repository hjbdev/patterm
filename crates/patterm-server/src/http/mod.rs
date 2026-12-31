//! HTTP: Patterm's request guard, flat Axum routes, and their handlers.

mod agent_files;
mod agents;
mod automations;
mod body;
mod bots;
pub(crate) mod browser;
mod context;
mod events;
mod feed;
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
mod sandboxes;
mod search;
mod secrets;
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

use axum::Json;
use axum::Router;
use axum::extract::{Request, State};
use axum::handler::Handler;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{MethodRouter, get};
use patterm_protocol::error::ApiError;

use crate::app::App;
use crate::config::ServerConfig;
use crate::error::{AppError, AppResult};

pub use body::{ApiJson, ApiQuery, PeerRelayed};
pub use events::send_data_changes;

/// Requests handled at once. A page load fetches about 40 script chunks
/// together, so files get their own, larger bound; sharing one turned a cold
/// first load into 503s.
const MAX_API_REQUESTS: usize = 32;
const MAX_FILE_REQUESTS: usize = 128;

const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// API router that records every registered route as a `"METHOD path"` telemetry channel.
#[derive(Default)]
pub(crate) struct ApiRouter {
    router: Router<App>,
    channels: Vec<String>,
}

impl ApiRouter {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn get<H, T>(self, path: &str, handler: H) -> Self
    where
        H: Handler<T, App>,
        T: 'static,
    {
        self.method("GET", path, axum::routing::get(handler))
    }

    pub(crate) fn post<H, T>(self, path: &str, handler: H) -> Self
    where
        H: Handler<T, App>,
        T: 'static,
    {
        self.method("POST", path, axum::routing::post(handler))
    }

    pub(crate) fn put<H, T>(self, path: &str, handler: H) -> Self
    where
        H: Handler<T, App>,
        T: 'static,
    {
        self.method("PUT", path, axum::routing::put(handler))
    }

    pub(crate) fn delete<H, T>(self, path: &str, handler: H) -> Self
    where
        H: Handler<T, App>,
        T: 'static,
    {
        self.method("DELETE", path, axum::routing::delete(handler))
    }

    fn method(mut self, method: &str, path: &str, handler: MethodRouter<App>) -> Self {
        self.channels.push(format!("{method} {path}"));
        self.router = self.router.route(path, handler);
        self
    }

    pub(crate) fn merge(mut self, other: Self) -> Self {
        self.channels.extend(other.channels);
        self.router = self.router.merge(other.router);
        self
    }

    pub(crate) fn map_router(mut self, map: impl FnOnce(Router<App>) -> Router<App>) -> Self {
        self.router = map(self.router);
        self
    }

    pub(crate) fn into_parts(self) -> (Router<App>, Vec<String>) {
        (self.router, self.channels)
    }
}

/// Builds the complete Axum router with explicit, flat routes and layered guards.
pub fn router(app: App) -> Router {
    router_with_channels(app).0
}

/// Builds the Axum router along with the sorted, deduplicated `"METHOD path"` list
/// used for telemetry inventory.
pub fn router_with_channels(app: App) -> (Router, Vec<String>) {
    let relayed_api = ApiRouter::new()
        .merge(bots::routes())
        .merge(browser::routes())
        .merge(updates::routes())
        .merge(settings::routes())
        .merge(agents::routes())
        .merge(agent_files::routes())
        .merge(projects::routes())
        .merge(history::routes())
        .merge(processes::routes())
        .merge(workbench::routes())
        .merge(palette::routes())
        .merge(notifications::routes())
        .merge(worktrees::routes())
        .merge(context::routes())
        .merge(timers::routes())
        .merge(routines::routes())
        .merge(sandboxes::routes())
        .merge(automations::routes())
        .merge(harnesses::routes())
        .merge(search::routes())
        .merge(feed::routes())
        .merge(figures::routes())
        .merge(secrets::routes())
        .merge(mcp_servers::routes())
        .merge(usage::routes())
        .merge(telemetry::routes())
        // A request naming a paired host's record runs there (`relay::allowlist::ROUTES` only).
        .map_router(|router| {
            router.route_layer(middleware::from_fn_with_state(
                app.clone(),
                crate::relay::client::routes,
            ))
        });

    let protected_api = ApiRouter::new()
        .post("/api/access/password", session::change_password)
        .get("/api/events", events::connect)
        .merge(remote::routes())
        // Owner-local: the model and index never leave this host.
        .merge(hosts::routes())
        .merge(uploads::routes())
        .merge(relayed_api)
        .map_router(|router| {
            router
                .route_layer(middleware::from_fn_with_state(
                    app.clone(),
                    telemetry::count_route,
                ))
                .route_layer(middleware::from_fn_with_state(app.clone(), require_sign_in))
        });

    let public_api = ApiRouter::new()
        .get("/api/session", session::show)
        .post("/api/login", session::login)
        .post("/api/logout", session::logout)
        .merge(peer::routes());

    let (api, mut channels) = ApiRouter::new()
        .merge(public_api)
        .merge(protected_api)
        .into_parts();
    channels.sort();
    channels.dedup();

    let router = Router::new()
        .route("/health", get(frontend::health))
        .route(frontend::FIGURE_FRAME_PATH, get(frontend::figure_frame))
        .route(frontend::FIGURE_HOST_PATH, get(frontend::figure_host))
        .route(frontend::FIGURE_HOST_JS_PATH, get(frontend::figure_host_js))
        .route(frontend::MCP_APP_FRAME_PATH, get(frontend::mcp_app_frame))
        .route(frontend::MCP_APP_HOST_PATH, get(frontend::mcp_app_host))
        .route(
            frontend::MCP_APP_HOST_JS_PATH,
            get(frontend::mcp_app_host_js),
        )
        .route(
            patterm_mcp_client::CALLBACK_PATH,
            get(mcp_servers::callback),
        )
        .merge(api)
        .fallback(frontend::file)
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .layer(middleware::from_fn_with_state(app.clone(), limit))
        .with_state(app);

    (router, channels)
}

/// Requests in flight, against [`MAX_API_REQUESTS`] and [`MAX_FILE_REQUESTS`].
#[derive(Debug, Default)]
pub struct InFlight {
    api: AtomicUsize,
    files: AtomicUsize,
}

impl InFlight {
    /// Gives an API request's place to others until the result is dropped. For
    /// one waiting on a paired host, whose link bounds its own requests, so a
    /// host that stops answering can't use up the places local requests need.
    pub fn lend_place(&self) -> LentPlace<'_> {
        self.api.fetch_sub(1, Ordering::Relaxed);
        LentPlace(&self.api)
    }
}

#[must_use]
pub struct LentPlace<'a>(&'a AtomicUsize);

impl Drop for LentPlace<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// Answers 503 past the bounds, before any other work. Runs outermost.
async fn limit(State(app): State<App>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let (count, max) = if path.starts_with("/api/") || path.starts_with("/oauth/") {
        (&app.in_flight.api, MAX_API_REQUESTS)
    } else {
        (&app.in_flight.files, MAX_FILE_REQUESTS)
    };
    // Given back on drop, so a client that leaves mid-request frees its place.
    let Some(_slot) = Slot::take(count, max) else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Patterm is busy; try again",
        );
    };
    next.run(request).await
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
/// headers to every response.
async fn guard(State(app): State<App>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path == crate::pairing::PEER_PAIR_PATH || path == crate::pairing::PEER_LINK_PATH {
        // Another host, not a browser: no Origin and no fetch metadata.
        if !allowed_peer(&app.config, &request) {
            let mut response = (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "error": "Request origin is not allowed" })),
            )
                .into_response();
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return response;
        }
    } else if !allowed(&app.config, &request) {
        return error(StatusCode::FORBIDDEN, "Request origin is not allowed");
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
    response
}

/// Every `/api` route but sign-in needs a signed-in browser once a password
/// is set.
async fn require_sign_in(
    State(app): State<App>,
    mut request: Request,
    next: Next,
) -> AppResult<Response> {
    // `client.api` from a paired host, which its link authenticated. The
    // peer link is separate from browser sessions and never routes onward.
    let relayed = request
        .extensions()
        .get::<crate::relay::serve::Relayed>()
        .is_some();
    let cookies = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok());
    let auth = session::validated_owner(&app.access, cookies);
    if !relayed && !auth.signed_in {
        return Err(AppError::http(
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

fn header_str(request: &Request, name: impl header::AsHeaderName) -> Option<&str> {
    request.headers().get(name).and_then(|v| v.to_str().ok())
}

fn allowed(config: &ServerConfig, request: &Request) -> bool {
    let origins = config.allowed_origins();
    let origin = header_str(request, header::ORIGIN);
    // A WebSocket upgrade is a GET, but its requests write.
    let writes = !matches!(*request.method(), Method::GET | Method::HEAD)
        || header_str(request, header::UPGRADE).is_some();
    let origin_ok = match origin {
        Some(origin) => origins.iter().any(|allowed| allowed == origin),
        None => !writes,
    };
    allowed_host(config, request, &origins)
        && origin_ok
        && (header_str(request, "sec-fetch-site") != Some("cross-site")
            || top_level_navigation(request))
}

fn allowed_peer(config: &ServerConfig, request: &Request) -> bool {
    allowed_host(config, request, &config.allowed_origins())
        && header_str(request, header::ORIGIN).is_none()
        && header_str(request, "sec-fetch-site").is_none()
}

fn allowed_host(config: &ServerConfig, request: &Request, origins: &[String]) -> bool {
    let host = header_str(request, header::HOST).unwrap_or_default();
    if !origins
        .iter()
        .any(|origin| crate::config::host_of(origin) == host)
    {
        return false;
    }
    // Tailscale Funnel would reach Patterm from the public internet.
    if request.headers().get("tailscale-funnel-request").is_some() {
        return false;
    }
    // Serve replaces the login header but preserves Host. A route can
    // outlive the data directory that held its owner. Local clients and
    // tagged devices send no login.
    request
        .headers()
        .get_all("tailscale-user-login")
        .iter()
        .all(|login| match &config.owner_login {
            Some(owner) => login.as_bytes() == owner.as_bytes(),
            None => !matches!(
                crate::config::hostname(host),
                "localhost" | "127.0.0.1" | "::1"
            ),
        })
}

/// Android launches installed web apps with a cross-site navigation, so page
/// loads are allowed but nothing else.
fn top_level_navigation(request: &Request) -> bool {
    matches!(*request.method(), Method::GET | Method::HEAD)
        && header_str(request, "sec-fetch-mode") == Some("navigate")
        && !matches!(
            header_str(request, "sec-fetch-dest"),
            Some("object" | "embed")
        )
}

/// A JSON error rendered as `{ "message": ... }` for middleware responses.
fn error(status: StatusCode, message: &str) -> Response {
    let mut response = (
        status,
        Json(ApiError {
            message: message.to_owned(),
        }),
    )
        .into_response();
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
        let mut builder = Request::builder()
            .method(Method::GET)
            .uri("/")
            .header(header::HOST, host);
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        builder.body(Body::empty()).expect("the request")
    }

    #[test]
    fn a_request_waiting_on_a_paired_host_leaves_room_for_another() {
        let in_flight = InFlight::default();
        let take = || Slot::take(&in_flight.api, 1);
        let waiting = take().expect("a place");
        assert!(take().is_none());

        let lent = in_flight.lend_place();
        let local = take().expect("the lent place");
        drop(lent);
        drop(local);
        assert!(take().is_none(), "the waiting request has its place back");
        drop(waiting);
        assert!(take().is_some());
    }

    #[test]
    fn only_me_checks_the_tailnet_login_even_on_loopback_hosts() {
        let mut config = config(9876, "https://box.tail1234.ts.net");
        config.owner_login = Some("owner@example.com".into());
        for origin in config.allowed_origins() {
            let host = crate::config::host_of(&origin);
            let mut read = request(host, None);
            let mut write = request(host, Some(&origin));
            *write.method_mut() = Method::POST;
            for req in [&mut read, &mut write] {
                assert!(allowed(&config, req));
                req.headers_mut().insert(
                    "tailscale-user-login",
                    HeaderValue::from_static("stranger@example.com"),
                );
                assert!(!allowed(&config, req), "{host}");
                req.headers_mut().insert(
                    "tailscale-user-login",
                    HeaderValue::from_static("owner@example.com"),
                );
                assert!(allowed(&config, req));
            }
            assert!(allowed_peer(&config, &read));
            read.headers_mut().append(
                "tailscale-user-login",
                HeaderValue::from_static("stranger@example.com"),
            );
            assert!(!allowed_peer(&config, &read));
        }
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
