//! The same surface as the Laravel spike's server, on plain Axum + rusqlite, for compile time
//! and binary size only: guard middleware, cookie check, JSON routes, bounded binary WebSocket,
//! a read-only rusqlite query on a blocking thread.
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use std::sync::{Arc, Mutex};

struct AppState { secret: String, origins: Vec<String>, db: Mutex<rusqlite::Connection> }

async fn guard(State(s): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let host = req.headers().get("host").and_then(|v| v.to_str().ok()).unwrap_or("");
    let origin = req.headers().get("origin").and_then(|v| v.to_str().ok());
    let ok = s.origins.iter().any(|o| o.trim_start_matches("http://") == host) && origin.is_none_or(|o| s.origins.iter().any(|a| a == o));
    if !ok { return StatusCode::FORBIDDEN.into_response(); }
    next.run(req).await
}

fn sign(secret: &str, issued: &str) -> String {
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("session.{issued}").as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

async fn require_sign_in(State(s): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let cookie = req.headers().get("cookie").and_then(|v| v.to_str().ok()).unwrap_or("");
    let ok = cookie.split(';').filter_map(|p| p.trim().strip_prefix("patterm_session=")).any(|t| {
        t.split_once('.').is_some_and(|(i, sig)| subtle::ConstantTimeEq::ct_eq(sign(&s.secret, i).as_bytes(), sig.as_bytes()).into())
    });
    if !ok { return StatusCode::UNAUTHORIZED.into_response(); }
    next.run(req).await
}

async fn login(Json(v): Json<serde_json::Value>) -> Response {
    let pw = v["password"].as_str().unwrap_or("").to_owned();
    let ok = tokio::task::spawn_blocking(move || {
        let p = scrypt::Params::new(15, 8, 1, 32).unwrap();
        let mut out = [0u8; 32];
        scrypt::scrypt(pw.as_bytes(), b"salt", &p, &mut out).is_ok()
    }).await.unwrap();
    Json(serde_json::json!({ "ok": ok })).into_response()
}

async fn count(State(s): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let n: i64 = tokio::task::block_in_place(|| s.db.lock().unwrap().query_row("select count(*) from sqlite_master", [], |r| r.get(0)).unwrap());
    Json(serde_json::json!({ "n": n }))
}

async fn events(ws: WebSocketUpgrade) -> Response {
    ws.max_write_buffer_size(256 * 1024).on_upgrade(serve_socket)
}

async fn serve_socket(socket: WebSocket) {
    use futures_util::{SinkExt, StreamExt};
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Message>(32);
    let writer = tokio::spawn(async move { while let Some(m) = rx.recv().await { if sink.send(m).await.is_err() { break; } } });
    while let Some(Ok(Message::Text(t))) = stream.next().await {
        if let Some(n) = t.as_str().strip_prefix("flood ") {
            for _ in 0..n.parse::<usize>().unwrap_or(0) {
                if tx.try_send(Message::Binary(vec![0u8; 65536].into())).is_err() { writer.abort(); return; }
            }
        }
    }
}

#[tokio::main]
async fn main() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    let state = Arc::new(AppState { secret: "s".repeat(43), origins: vec!["http://127.0.0.1:47189".into()], db: Mutex::new(db) });
    let protected = Router::new().route("/api/events", get(events)).route("/api/count", get(count))
        .layer(middleware::from_fn_with_state(state.clone(), require_sign_in));
    let app = Router::new().route("/health", get(|| async { "ok" })).route("/api/login", post(login)).merge(protected)
        .layer(middleware::from_fn_with_state(state.clone(), guard)).with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:47189").await.unwrap();
    axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap();
}
