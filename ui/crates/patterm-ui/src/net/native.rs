//! Native Linux/desktop HTTP + WebSocket transport running on a background Tokio thread.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use patterm_protocol::session::ServerSession;
use reqwest::StatusCode;
use reqwest::header::{COOKIE, ORIGIN, SET_COOKIE};
use serde_json::{Value, json};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

use super::{
    EventSink, NetCommand, NetEvent, build_ws_payload, origin_of, parse_ws_text, ws_url_of,
};

#[derive(Clone)]
pub struct NativeNet {
    tx: UnboundedSender<NetCommand>,
}

impl NativeNet {
    pub fn start(server_url: String, sink: EventSink) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("patterm-ui-net".to_owned())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("tokio runtime for patterm-ui net");
                rt.block_on(run_loop(server_url, rx, sink));
            })
            .expect("spawn patterm-ui-net thread");
        Self { tx }
    }

    pub fn send(&self, cmd: NetCommand) {
        let _ = self.tx.send(cmd);
    }
}

struct SharedHttp {
    server_url: String,
    origin: String,
    http: reqwest::Client,
    sink: EventSink,
}

async fn run_loop(server_url: String, mut rx: UnboundedReceiver<NetCommand>, sink: EventSink) {
    let origin = origin_of(&server_url);
    let ws_url = ws_url_of(&server_url);
    let http = reqwest::Client::builder()
        .cookie_store(true)
        .timeout(Duration::from_secs(15))
        .build()
        .expect("reqwest client");
    let shared = std::sync::Arc::new(SharedHttp {
        server_url: server_url.trim_end_matches('/').to_owned(),
        origin,
        http,
        sink: sink.clone(),
    });

    let mut cookie: Option<String> = None;
    let mut backoff_ms = 1_000u64;
    let mut next_ws_id = 1u64;

    'outer: loop {
        // Check session status before opening the WebSocket so an unauthenticated
        // server prompts for sign-in cleanly instead of failing the WS handshake.
        match check_session(&shared).await {
            Ok(Some(session)) if session.password_set && !session.signed_in => {
                (sink)(NetEvent::AuthRequired {
                    detail: "Sign in to connect to Patterm".to_owned(),
                });
                while let Some(cmd) = rx.recv().await {
                    match cmd {
                        NetCommand::SignIn { password } => {
                            if let Some(new_cookie) = perform_sign_in(&shared, &password).await {
                                cookie = Some(new_cookie);
                                backoff_ms = 1_000;
                                break;
                            }
                        }
                        NetCommand::HttpGet { id, path } => {
                            spawn_http_get(shared.clone(), id, path);
                        }
                        NetCommand::HttpPost { id, path, body } => {
                            spawn_http_post(shared.clone(), id, path, body);
                        }
                        NetCommand::HttpUpload { id, path, file } => {
                            spawn_http_upload(shared.clone(), id, path, file);
                        }
                        NetCommand::HttpPut { id, path, body } => {
                            spawn_http_send(shared.clone(), reqwest::Method::PUT, id, path, body);
                        }
                        NetCommand::HttpDelete { id, path } => {
                            spawn_http_send(shared.clone(), reqwest::Method::DELETE, id, path, None);
                        }
                        NetCommand::Reconnect => break,
                        _ => {}
                    }
                }
            }
            Ok(_) => {}
            Err(err) => {
                (sink)(NetEvent::Disconnected {
                    reason: format!("Server unreachable: {err}"),
                });
                if !wait_or_command(&mut rx, &shared, &mut cookie, backoff_ms).await {
                    break 'outer;
                }
                backoff_ms = (backoff_ms * 2).min(5_000);
                continue;
            }
        }

        let Ok(mut req) = ws_url.as_str().into_client_request() else {
            (sink)(NetEvent::Disconnected {
                reason: format!("Invalid WebSocket URL: {ws_url}"),
            });
            break;
        };
        if let Ok(origin_hdr) = HeaderValue::from_str(&shared.origin) {
            req.headers_mut().insert(ORIGIN, origin_hdr);
        }
        if let Some(c) = &cookie {
            if let Ok(cookie_hdr) = HeaderValue::from_str(c) {
                req.headers_mut().insert(COOKIE, cookie_hdr);
            }
        }

        match connect_async(req).await {
            Ok((ws_stream, _)) => {
                backoff_ms = 1_000;
                (sink)(NetEvent::Connected);
                let (mut ws_write, mut ws_read) = ws_stream.split();
                let mut pending: HashMap<u64, String> = HashMap::new();

                loop {
                    tokio::select! {
                        biased;
                        msg = ws_read.next() => {
                            match msg {
                                Some(Ok(Message::Text(txt))) => {
                                    if let Some(ev) = parse_ws_text(&txt, &mut pending) {
                                        (sink)(ev);
                                    }
                                }
                                Some(Ok(Message::Binary(bytes))) => {
                                    (sink)(NetEvent::TerminalFrame(bytes.to_vec()));
                                }
                                Some(Ok(Message::Ping(p))) => {
                                    if ws_write.send(Message::Pong(p)).await.is_err() {
                                        break;
                                    }
                                }
                                Some(Ok(Message::Close(frame))) => {
                                    let reason = frame
                                        .map(|f| format!("Closed ({}): {}", f.code, f.reason))
                                        .unwrap_or_else(|| "Socket closed".to_owned());
                                    (sink)(NetEvent::Disconnected { reason });
                                    break;
                                }
                                Some(Err(e)) => {
                                    (sink)(NetEvent::Disconnected { reason: e.to_string() });
                                    break;
                                }
                                None => {
                                    (sink)(NetEvent::Disconnected { reason: "Connection ended".to_owned() });
                                    break;
                                }
                                _ => {}
                            }
                        }
                        cmd = rx.recv() => {
                            let Some(cmd) = cmd else {
                                break 'outer;
                            };
                            match cmd {
                                NetCommand::SignIn { password } => {
                                    if let Some(new_cookie) = perform_sign_in(&shared, &password).await {
                                        cookie = Some(new_cookie);
                                    }
                                }
                                NetCommand::HttpGet { id, path } => {
                                    spawn_http_get(shared.clone(), id, path);
                                }
                                NetCommand::HttpPost { id, path, body } => {
                                    spawn_http_post(shared.clone(), id, path, body);
                                }
                                NetCommand::HttpUpload { id, path, file } => {
                                    spawn_http_upload(shared.clone(), id, path, file);
                                }
                                NetCommand::HttpPut { id, path, body } => {
                                    spawn_http_send(shared.clone(), reqwest::Method::PUT, id, path, body);
                                }
                                NetCommand::HttpDelete { id, path } => {
                                    spawn_http_send(shared.clone(), reqwest::Method::DELETE, id, path, None);
                                }
                                NetCommand::Reconnect => {
                                    let _ = ws_write.close().await;
                                    break;
                                }
                                other => {
                                    let ws_id = next_ws_id;
                                    next_ws_id = next_ws_id.wrapping_add(1).max(1);
                                    if let Some((client_id, payload)) = build_ws_payload(ws_id, &other) {
                                        pending.insert(ws_id, client_id.clone());
                                        if let Err(err) = ws_write.send(Message::Text(payload.into())).await {
                                            pending.remove(&ws_id);
                                            (sink)(NetEvent::RpcReply {
                                                id: client_id,
                                                ok: false,
                                                result: None,
                                                error: Some(err.to_string()),
                                            });
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Err(tokio_tungstenite::tungstenite::Error::Http(resp))
                if resp.status() == StatusCode::UNAUTHORIZED =>
            {
                (sink)(NetEvent::AuthRequired {
                    detail: "Authentication required (401)".to_owned(),
                });
            }
            Err(err) => {
                (sink)(NetEvent::Disconnected {
                    reason: err.to_string(),
                });
            }
        }

        if !wait_or_command(&mut rx, &shared, &mut cookie, backoff_ms).await {
            break;
        }
        backoff_ms = (backoff_ms * 2).min(5_000);
    }
}

async fn wait_or_command(
    rx: &mut UnboundedReceiver<NetCommand>,
    shared: &std::sync::Arc<SharedHttp>,
    cookie: &mut Option<String>,
    delay_ms: u64,
) -> bool {
    let sleep = tokio::time::sleep(Duration::from_millis(delay_ms));
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return true,
            cmd = rx.recv() => {
                let Some(cmd) = cmd else {
                    return false;
                };
                match cmd {
                    NetCommand::SignIn { password } => {
                        if let Some(new_cookie) = perform_sign_in(shared, &password).await {
                            *cookie = Some(new_cookie);
                            return true;
                        }
                    }
                    NetCommand::HttpGet { id, path } => {
                        spawn_http_get(shared.clone(), id, path);
                    }
                    NetCommand::HttpPost { id, path, body } => {
                        spawn_http_post(shared.clone(), id, path, body);
                    }
                    NetCommand::HttpUpload { id, path, file } => {
                        spawn_http_upload(shared.clone(), id, path, file);
                    }
                    NetCommand::HttpPut { id, path, body } => {
                        spawn_http_send(shared.clone(), reqwest::Method::PUT, id, path, body);
                    }
                    NetCommand::HttpDelete { id, path } => {
                        spawn_http_send(shared.clone(), reqwest::Method::DELETE, id, path, None);
                    }
                    NetCommand::Reconnect => return true,
                    _ => {}
                }
            }
        }
    }
}

async fn check_session(shared: &SharedHttp) -> Result<Option<ServerSession>, String> {
    let url = format!("{}/api/session", shared.server_url);
    let resp = shared
        .http
        .get(&url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    let session = resp
        .json::<ServerSession>()
        .await
        .map_err(|e| e.to_string())?;
    Ok(Some(session))
}

async fn perform_sign_in(shared: &SharedHttp, password: &str) -> Option<String> {
    let url = format!("{}/api/login", shared.server_url);
    let resp = shared
        .http
        .post(&url)
        .header(ORIGIN, &shared.origin)
        .json(&json!({ "password": password }))
        .send()
        .await;

    match resp {
        Ok(r) if r.status().is_success() => {
            let cookie_val = r
                .headers()
                .get_all(SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .filter_map(|raw| raw.split(';').next())
                .collect::<Vec<_>>()
                .join("; ");
            (shared.sink)(NetEvent::RpcReply {
                id: "__sign_in".to_owned(),
                ok: true,
                result: Some(json!({ "signed_in": true })),
                error: None,
            });
            Some(cookie_val)
        }
        Ok(r) => {
            let status = r.status();
            let text = r.text().await.unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| format!("HTTP {status}"));
            (shared.sink)(NetEvent::RpcReply {
                id: "__sign_in".to_owned(),
                ok: false,
                result: None,
                error: Some(msg),
            });
            None
        }
        Err(err) => {
            (shared.sink)(NetEvent::RpcReply {
                id: "__sign_in".to_owned(),
                ok: false,
                result: None,
                error: Some(err.to_string()),
            });
            None
        }
    }
}

fn spawn_http_post(
    shared: std::sync::Arc<SharedHttp>,
    id: String,
    path: String,
    body: Option<Value>,
) {
    spawn_http_send(shared, reqwest::Method::POST, id, path, body);
}

fn spawn_http_send(
    shared: std::sync::Arc<SharedHttp>,
    method: reqwest::Method,
    id: String,
    path: String,
    body: Option<Value>,
) {
    tokio::spawn(async move {
        let url = absolute_url(&shared, path);
        let mut req = shared
            .http
            .request(method, &url)
            .header(ORIGIN, &shared.origin);
        if let Some(body) = &body {
            req = req.json(body);
        }
        report_post(&shared, id, req).await;
    });
}

/// Reads a picked file on a blocking worker, then posts its bytes.
fn spawn_http_upload(
    shared: std::sync::Arc<SharedHttp>,
    id: String,
    path: String,
    file: rune::FileHandle,
) {
    tokio::spawn(async move {
        let bytes = match tokio::task::spawn_blocking(move || file.read_bytes()).await {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(err)) => {
                (shared.sink)(NetEvent::RpcReply {
                    id,
                    ok: false,
                    result: None,
                    error: Some(format!("Could not read the file: {err}")),
                });
                return;
            }
            Err(err) => {
                (shared.sink)(NetEvent::RpcReply {
                    id,
                    ok: false,
                    result: None,
                    error: Some(err.to_string()),
                });
                return;
            }
        };
        let url = absolute_url(&shared, path);
        let req = shared
            .http
            .post(&url)
            .header(ORIGIN, &shared.origin)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes);
        report_post(&shared, id, req).await;
    });
}

fn absolute_url(shared: &SharedHttp, path: String) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        path
    } else if path.starts_with('/') {
        format!("{}{}", shared.server_url, path)
    } else {
        format!("{}/{}", shared.server_url, path)
    }
}

async fn report_post(shared: &SharedHttp, id: String, req: reqwest::RequestBuilder) {
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            if status == StatusCode::UNAUTHORIZED {
                (shared.sink)(NetEvent::AuthRequired {
                    detail: "Session expired or unauthorized".to_owned(),
                });
            }
            let text = resp.text().await.unwrap_or_default();
            if status.is_success() {
                match serde_json::from_str::<Value>(&text) {
                    Ok(val) => (shared.sink)(NetEvent::RpcReply {
                        id,
                        ok: true,
                        result: Some(val),
                        error: None,
                    }),
                    Err(_) if text.trim().is_empty() => (shared.sink)(NetEvent::RpcReply {
                        id,
                        ok: true,
                        result: Some(Value::Null),
                        error: None,
                    }),
                    Err(e) => (shared.sink)(NetEvent::RpcReply {
                        id,
                        ok: false,
                        result: None,
                        error: Some(format!("JSON decode error: {e}")),
                    }),
                }
            } else {
                let msg = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_else(|| format!("HTTP {status}"));
                (shared.sink)(NetEvent::RpcReply {
                    id,
                    ok: false,
                    result: None,
                    error: Some(msg),
                });
            }
        }
        Err(err) => (shared.sink)(NetEvent::RpcReply {
            id,
            ok: false,
            result: None,
            error: Some(err.to_string()),
        }),
    }
}

fn spawn_http_get(shared: std::sync::Arc<SharedHttp>, id: String, path: String) {
    tokio::spawn(async move {
        let url = if path.starts_with("http://") || path.starts_with("https://") {
            path
        } else if path.starts_with('/') {
            format!("{}{}", shared.server_url, path)
        } else {
            format!("{}/{}", shared.server_url, path)
        };
        match shared.http.get(&url).send().await {
            Ok(resp) => {
                let status = resp.status();
                if status == StatusCode::UNAUTHORIZED {
                    (shared.sink)(NetEvent::AuthRequired {
                        detail: "Session expired or unauthorized".to_owned(),
                    });
                }
                let text = resp.text().await.unwrap_or_default();
                if status.is_success() {
                    match serde_json::from_str::<Value>(&text) {
                        Ok(val) => (shared.sink)(NetEvent::RpcReply {
                            id,
                            ok: true,
                            result: Some(val),
                            error: None,
                        }),
                        Err(e) => (shared.sink)(NetEvent::RpcReply {
                            id,
                            ok: false,
                            result: None,
                            error: Some(format!("JSON decode error: {e}")),
                        }),
                    }
                } else {
                    let msg = serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
                        .unwrap_or_else(|| format!("HTTP {status}"));
                    (shared.sink)(NetEvent::RpcReply {
                        id,
                        ok: false,
                        result: None,
                        error: Some(msg),
                    });
                }
            }
            Err(err) => (shared.sink)(NetEvent::RpcReply {
                id,
                ok: false,
                result: None,
                error: Some(err.to_string()),
            }),
        }
    });
}
