//! Throwaway Laravel Rust app for spike M0.8.
pub mod access;
pub mod dbsetup;
pub mod testing;

use std::sync::atomic::{AtomicU64, Ordering};

use access::ServerAccess;
use laravel::Application;
use laravel::axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::http::{Next, Request, Response, middleware};
use laravel::prelude::*;

/// Server-wide settings the guard reads. Registered as a container instance.
pub struct Guard {
    pub allowed_origins: Vec<String>,
    pub restart: tokio::sync::Notify,
    pub slow_disconnects: AtomicU64,
}

impl Guard {
    pub fn for_ports(ports: &[(&str, u16)]) -> Self {
        let mut allowed_origins = Vec::new();
        for (host, port) in ports {
            allowed_origins.push(format!("http://{host}:{port}"));
        }
        if let Some((_, port)) = ports.first() {
            allowed_origins.push(format!("http://localhost:{port}"));
        }
        Self { allowed_origins, restart: tokio::sync::Notify::new(), slow_disconnects: AtomicU64::new(0) }
    }
    fn hosts(&self) -> impl Iterator<Item = &str> {
        self.allowed_origins.iter().map(|o| o.trim_start_matches("http://"))
    }
}

pub fn data_dir() -> std::path::PathBuf {
    std::env::var_os("M08_DATA").map(Into::into).unwrap_or_else(|| {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scratch/data")
    })
}

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_services(|app| {
            let dir = data_dir();
            let access = ServerAccess::load(&dir.join("server-access.json")).expect("server-access.json");
            app.instance(access);
            app.instance(Guard::for_ports(&[("127.0.0.1", 47180), ("127.0.0.2", 47181)]));
        })
        .with_config(|config, _env| {
            dbsetup::configure_databases(config);
        })
        .with_middleware(|middleware, _| {
            use laravel::http::middleware::{ConvertEmptyStringsToNull, TrimStrings, TrustHosts};
            // Patterm's API takes JSON verbatim: no trimming, no "" -> null.
            middleware.remove::<TrimStrings>();
            middleware.remove::<ConvertEmptyStringsToNull>();
            // TrustHosts 400s every Host but APP_URL in production; patterm_guard replaces it.
            middleware.remove::<TrustHosts>();
            // Patterm does its own Host/Origin checks (Tailscale headers, fetch metadata).
            middleware.append(patterm_guard);
        })
        .with_routing(|routing, _| {
            // `routes` = no web group (no session, CSRF, encrypted cookies) and no /api prefix.
            routing.routes(routes);
        })
}

fn routes(route: &mut Router) {
    route.get("/health", health);
    route.get("/api/session", session);
    route.post("/api/login", login);
    route.middleware(require_sign_in).group(|route| {
        route.get("/api/events", events);
        route.post("/api/echo", echo);
        route.post("/api/restart", restart);
    });
}

async fn health() -> laravel::axum::Json<serde_json::Value> {
    laravel::axum::Json(serde_json::json!({ "ok": true }))
}

async fn session(access: Inject<ServerAccess>, request: Request) -> laravel::axum::Json<serde_json::Value> {
    let signed_in = access.allows(request.header("cookie"));
    laravel::axum::Json(serde_json::json!({ "password_set": access.password_set(), "signed_in": signed_in }))
}

#[derive(serde::Deserialize)]
struct LoginBody {
    password: String,
}

async fn login(
    access: Inject<ServerAccess>,
    laravel::axum::Json(body): laravel::axum::Json<LoginBody>,
) -> laravel::Result<Response> {
    match access.sign_in(body.password).await {
        Some(token) => Ok(Response::new(laravel::axum::Json(serde_json::json!({ "ok": true })))
            .with_header("set-cookie", ServerAccess::session_cookie(&token, false))),
        None => Ok(Response::new(laravel::axum::Json(serde_json::json!({ "ok": false }))).with_status(401)),
    }
}

async fn echo(laravel::axum::Json(body): laravel::axum::Json<serde_json::Value>) -> laravel::axum::Json<serde_json::Value> {
    laravel::axum::Json(body)
}

async fn restart(guard: Inject<Guard>) -> laravel::axum::Json<serde_json::Value> {
    guard.restart.notify_one();
    laravel::axum::Json(serde_json::json!({ "restarting": true }))
}

/// Host/Origin/fetch-metadata checks ported from WebServer.allowed().
#[middleware]
pub async fn patterm_guard(guard: Inject<Guard>, request: Request, next: Next) -> laravel::Result<Response> {
    let host = request.header("host").unwrap_or("");
    let origin = request.header("origin");
    let upgrade = request.header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    let host_ok = guard.hosts().any(|h| h == host) && request.header("tailscale-funnel-request").is_none();
    let origin_ok = match origin {
        Some(o) => guard.allowed_origins.iter().any(|a| a == o),
        None => !upgrade, // WebSocket upgrades must carry an Origin.
    };
    let cross_site = request.header("sec-fetch-site") == Some("cross-site");
    let top_level_nav = request.header("sec-fetch-mode") == Some("navigate")
        && matches!(request.uri().path(), p if !p.starts_with("/api/"));
    if !host_ok || !origin_ok || (cross_site && !top_level_nav) {
        return Ok(Response::new((http_status(403), "forbidden")));
    }
    Ok(next.run(request).await)
}

fn http_status(code: u16) -> laravel::axum::http::StatusCode {
    laravel::axum::http::StatusCode::from_u16(code).unwrap()
}

#[middleware]
pub async fn require_sign_in(access: Inject<ServerAccess>, request: Request, next: Next) -> laravel::Result<Response> {
    if !access.allows(request.header("cookie")) {
        return Ok(Response::new((http_status(401), "sign in")));
    }
    Ok(next.run(request).await)
}

/// Raw WebSocket through Axum's extractor. Text "flood N" makes the server push N binary
/// frames of 64 KiB through a bounded queue; a full queue disconnects the consumer.
async fn events(guard: Inject<Guard>, ws: WebSocketUpgrade) -> laravel::axum::response::Response {
    ws.max_message_size(1 << 20)
        .write_buffer_size(64 * 1024)
        .max_write_buffer_size(256 * 1024)
        .on_upgrade(move |socket| serve_socket(socket, guard))
}

const QUEUE_FRAMES: usize = 32;

async fn serve_socket(socket: WebSocket, guard: Inject<Guard>) {
    use futures_util::{SinkExt, StreamExt};
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Message>(QUEUE_FRAMES);
    let writer = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            if sink.send(message).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    while let Some(Ok(message)) = stream.next().await {
        let Message::Text(text) = message else { continue };
        if text.as_str() == "db" {
            // Open issue #462: no Context inside on_upgrade.
            let r = tokio::spawn(async { laravel::db::connection_for::<laravel::db::sqlx::Sqlite>("app").map(|_| ()) }).await;
            let reply = match r { Ok(Ok(())) => "db: ok".to_string(), Ok(Err(e)) => format!("db: error {e}"), Err(e) => format!("db: panicked {}", e.is_panic()) };
            let _ = tx.send(Message::Text(reply.into())).await;
            continue;
        }
        if let Some(n) = text.as_str().strip_prefix("flood ") {
            let n: usize = n.trim().parse().unwrap_or(0);
            let mut slow = false;
            for i in 0..n {
                let mut frame = vec![0u8; 64 * 1024];
                frame[..8].copy_from_slice(&(i as u64).to_le_bytes());
                if tx.try_send(Message::Binary(frame.into())).is_err() {
                    slow = true;
                    break;
                }
                tokio::task::yield_now().await;
            }
            if slow {
                guard.slow_disconnects.fetch_add(1, Ordering::Relaxed);
                eprintln!("[ws] queue full ({QUEUE_FRAMES} frames): disconnecting slow consumer");
                writer.abort(); // drops the sink: TCP connection closes without draining.
                return;
            }
            let _ = tx.send(Message::Text("done".into())).await;
        }
    }
    drop(tx);
    let _ = writer.await;
}
