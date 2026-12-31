//! The executing host's side: what a paired host's owner UI runs here.
//!
//! - `client.api` runs one of [`allowlist::ROUTES`] through this server's
//!   own router, as the owner, so it answers exactly as it would a browser.
//! - `client.socket` runs one of [`allowlist::OPERATIONS`] as the paired
//!   host's socket client for its link generation, through the same control
//!   gate as a browser's request. That client hears its terminals' frames
//!   and events, which go back over the link.
//! - `client.upload` saves a file for one of this host's agents; streamed
//!   uploads use `client.upload.begin`, `.chunk`, `.finish` and `.abort`
//!   within bounded temporary sessions.
//!
//! Nothing here routes onward: a request that names another host's record,
//! or a host, gets 400.

use axum::body::{Body, Bytes};
use axum::extract::ws::Message;
use axum::http::{Request, StatusCode, header};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tower::ServiceExt as _;

use super::allowlist;
use super::{NOT_AVAILABLE, NOT_RELAYED, ONWARD, ids};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::pairing::{PeerCaller, Peers};
use crate::socket::{ClientId, Inbox, Sockets};

/// Marks a request `client.api` runs, so `require_sign_in` lets it through:
/// the link has authenticated the owner's other host. Only this module
/// sets it; a request from outside can't carry an extension.
#[derive(Clone, Debug)]
pub struct Relayed {
    pub host_id: String,
}

/// The binary terminal frame header: `'P' 'T' 0x01`.
pub const FRAME_MAGIC: [u8; 3] = [b'P', b'T', 0x01];
/// Process IDs in a frame header are 1 to 200 bytes.
pub const MAX_FRAME_ID: usize = 200;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiRequest {
    method: String,
    path: String,
    #[serde(default)]
    query: Option<Map<String, Value>>,
    #[serde(default)]
    body: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SocketRequest {
    op: String,
    #[serde(default)]
    args: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadRequest {
    name: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadBeginRequest {
    name: String,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadChunkRequest {
    id: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadFinishRequest {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadAbortRequest {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConversationRequest {
    process_id: String,
    subscribed: bool,
    #[serde(default)]
    snapshot: Option<bool>,
    /// Reply with this host's bounded window, uncompressed, without waking
    /// the agent. An older host refuses the field, and the caller falls
    /// back to the plain subscription.
    #[serde(default)]
    window: Option<bool>,
    /// With `window`, this host's receipt for the window the caller holds,
    /// or empty: the reply carries `window_sync` and only what changed.
    /// A host from before deltas refuses the field, and the caller asks
    /// for whole windows instead.
    #[serde(default)]
    window_base: Option<String>,
}

/// A receipt is a SHA-256 in hex.
const MAX_WINDOW_BASE: usize = 64;

fn bad_request(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::BAD_REQUEST, message.into())
}

fn forbidden(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::FORBIDDEN, message.into())
}

fn parse<T: for<'de> Deserialize<'de>>(params: Value) -> AppResult<T> {
    serde_json::from_value(params).map_err(|error| bad_request(error.to_string()))
}

/// `client.api {method, path, query?, body?}`.
pub async fn api(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    let request: ApiRequest = parse(params)?;
    let (path, raw_query) = match request.path.split_once('?') {
        Some((path, query)) => (path.to_owned(), Some(query.to_owned())),
        None => (request.path.clone(), None),
    };
    if raw_query.is_some() {
        return Err(bad_request("Send the query as `query`."));
    }
    let method = request.method.to_ascii_uppercase();
    let Some((route, segments)) = allowlist::route_for(&method, &path) else {
        return Err(forbidden(NOT_RELAYED));
    };
    let task_output =
        route.method == "GET" && route.path == "/api/agents/{process}/tasks/{task}/output";
    for (name, segment) in &segments {
        // An Antigravity task ID such as `tool:abc` is opaque and may contain
        // a colon. Everything else keeps the onward-routing guard.
        if task_output && *name == "task" {
            continue;
        }
        if percent_decode(segment).contains(':') {
            return Err(bad_request(ONWARD));
        }
    }
    let query = request.query.unwrap_or_default();
    let query_value = Value::Object(query.clone());
    if ids::routes_onward(&query_value) || request.body.as_ref().is_some_and(ids::routes_onward) {
        return Err(bad_request(ONWARD));
    }
    run_route(app, caller, &method, &path, &query, request.body).await
}

/// Runs an allowed route through this server's router, as the owner.
async fn run_route(
    app: &App,
    caller: &PeerCaller,
    method: &str,
    path: &str,
    query: &Map<String, Value>,
    body: Option<Value>,
) -> AppResult<Value> {
    let Some(router) = app.peers.relay().router.get().cloned() else {
        return Err(AppError::http(
            StatusCode::SERVICE_UNAVAILABLE,
            NOT_AVAILABLE,
        ));
    };
    let config = &app.config;
    let mut uri = path.to_owned();
    if !query.is_empty() {
        let mut encoded = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in query {
            match value {
                Value::Null => {}
                Value::String(text) => {
                    encoded.append_pair(key, text);
                }
                other => {
                    encoded.append_pair(key, &other.to_string());
                }
            }
        }
        uri = format!("{uri}?{}", encoded.finish());
    }
    let mut builder = Request::builder()
        .method(method)
        .uri(&uri)
        .header(header::HOST, config.public_host())
        .header(header::ORIGIN, &config.public_origin)
        .header("sec-fetch-site", "same-origin");
    let body = match body {
        Some(body) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&body)?)
        }
        None if !matches!(method, "GET" | "DELETE") => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from("{}")
        }
        None => Body::empty(),
    };
    let mut request = builder
        .body(body)
        .map_err(|error| bad_request(error.to_string()))?;
    request.extensions_mut().insert(Relayed {
        host_id: caller.host_id.clone(),
    });
    let Ok(response) = router.oneshot(request).await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), crate::pairing::MAX_FRAME_BYTES)
        .await
        .map_err(|_| {
            AppError::http(
                StatusCode::INSUFFICIENT_STORAGE,
                "The reply is too large to relay",
            )
        })?;
    let value: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    if status.is_success() {
        return Ok(value);
    }
    if status.is_client_error() {
        let message = value["message"]
            .as_str()
            .or_else(|| value["error"].as_str())
            .map_or_else(
                || format!("Request failed ({})", status.as_u16()),
                str::to_owned,
            );
        return Err(AppError::http(status, message));
    }
    // A fault here was reported where it happened, by the route; the other
    // host shows only that the request failed.
    Err(AppError::http(status, "Server Error"))
}

/// `client.socket {op, args}`.
pub async fn socket(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    let request: SocketRequest = parse(params)?;
    run_socket(app, caller, &request.op, request.args).await
}

async fn run_socket(app: &App, caller: &PeerCaller, op: &str, args: Value) -> AppResult<Value> {
    if !allowlist::operation_allowed(op) {
        return Err(forbidden(NOT_RELAYED));
    }
    if !args.is_object() {
        return Err(bad_request("args must be an object"));
    }
    if ids::routes_onward(&args) {
        return Err(bad_request(ONWARD));
    }
    let Some(sockets) = app.peers.relay().sockets().cloned() else {
        return Err(AppError::http(
            StatusCode::SERVICE_UNAVAILABLE,
            NOT_AVAILABLE,
        ));
    };
    let client = peer_client(&app.peers, &sockets, caller)?;
    let taking = (op == "patterm:terminal:take-control")
        .then(|| args["process_id"].as_str().map(str::to_owned))
        .flatten();
    let mut reply = sockets.run(app, client, op, args).await?;
    if let Some(id) = taking
        && reply.is_object()
    {
        sockets.stamp_control(client, &id, &mut reply);
    }
    Ok(reply)
}

/// `client.conversation {process_id, subscribed, snapshot?, window?}`:
/// subscribes this host's peer client to the agent, so its conversation
/// events cross the link. The same subscribe operation runs here as for a
/// local browser. With `window`, the reply also carries the bounded window
/// the other host's receipts start from; it never wakes the agent.
pub async fn conversation(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    let request: ConversationRequest = parse(params)?;
    let window = request.subscribed && request.window == Some(true);
    if request
        .window_base
        .as_ref()
        .is_some_and(|base| base.len() > MAX_WINDOW_BASE)
    {
        return Err(bad_request("window_base is not a receipt"));
    }
    let mut args = json!({
        "process_id": request.process_id,
        "subscribed": request.subscribed,
    });
    // A window read leaves a sleeping agent asleep, whatever else was asked.
    if let Some(snapshot) = request.snapshot
        && !window
    {
        args["snapshot"] = Value::Bool(snapshot);
    }
    if ids::routes_onward(&args) {
        return Err(bad_request(ONWARD));
    }
    let Some(sockets) = app.peers.relay().sockets().cloned() else {
        return Err(AppError::http(
            StatusCode::SERVICE_UNAVAILABLE,
            NOT_AVAILABLE,
        ));
    };
    let client = peer_client(&app.peers, &sockets, caller)?;
    let mut reply = sockets
        .run(app, client, "patterm:agent:subscribe", args)
        .await?;
    if !window {
        sockets.stamp_control(client, &request.process_id, &mut reply);
        return Ok(reply);
    }
    let process_id = &request.process_id;
    // The subscription has already succeeded. A slow optional window must
    // not consume the relay deadline and turn that success into a failure.
    let read = async {
        match request.window_base.as_deref() {
            Some(base) => app.agents.paired_window_since(app, process_id, base).await,
            None => Ok(app
                .agents
                .paired_window(app, process_id)
                .await?
                .map(|window| (Some(window), None))),
        }
    };
    let Ok(result) = tokio::time::timeout(std::time::Duration::from_secs(2), read).await else {
        sockets.stamp_control(client, process_id, &mut reply);
        return Ok(reply);
    };
    match result {
        // A release or a closed link may have overtaken the read.
        Ok(Some((conversation, sync))) if sockets.client_subscribed(client, process_id) => {
            if let Some(conversation) = conversation {
                reply["conversation"] = serde_json::to_value(conversation)?;
            }
            if let Some(sync) = sync {
                reply["window_sync"] = serde_json::to_value(sync)?;
            }
        }
        Ok(_) => {}
        Err(error) => reply["snapshot_error"] = Value::String(error.to_string()),
    }
    sockets.stamp_control(client, process_id, &mut reply);
    Ok(reply)
}

/// This host's socket client for the caller's link generation, connected
/// only while that generation is current. Closing it releases the control
/// and subscriptions it held.
fn peer_client(peers: &Peers, sockets: &Sockets, caller: &PeerCaller) -> AppResult<ClientId> {
    let state = peers.relay();
    let existing = |inner: &super::Inner| {
        inner
            .peer_clients
            .get(&caller.host_id)
            .filter(|(generation, _)| *generation == caller.generation)
            .map(|(_, client)| *client)
    };
    if let Some(client) = existing(&state.lock()) {
        return Ok(client);
    }
    // Granting control reads the relay while holding the socket control
    // lock. Create the candidate socket before taking the relay lock.
    let (client, inbox) = sockets.connect_peer();
    let selected = {
        let mut inner = state.lock();
        if let Some(existing) = existing(&inner) {
            Some(existing)
        } else if inner.current(&caller.host_id, caller.generation) {
            inner
                .peer_clients
                .insert(caller.host_id.clone(), (caller.generation, client));
            Some(client)
        } else {
            None
        }
    };
    if selected != Some(client) {
        sockets.disconnect_peer(client);
        return selected.ok_or_else(|| AppError::http(StatusCode::CONFLICT, "The link closed."));
    }
    let peers = peers.clone();
    let sockets = sockets.clone();
    let host_id = caller.host_id.clone();
    let generation = caller.generation;
    tokio::spawn(forward(peers, sockets, host_id, generation, client, inbox));
    Ok(client)
}

/// Sends what the paired host's client hears back over its generation,
/// until that generation closes.
async fn forward(
    peers: Peers,
    sockets: Sockets,
    host_id: String,
    generation: u64,
    client: ClientId,
    mut inbox: Inbox,
) {
    let closed = peers.generation_closed(&host_id, generation);
    tokio::pin!(closed);
    loop {
        // What waits here meanwhile counts against this client, which then
        // misses terminal frames and gets a fresh screen (`Sockets`), instead
        // of filling the link ahead of everything else on it.
        tokio::select! {
            () = &mut closed => break,
            () = peers.caught_up(&host_id, generation) => {}
        }
        let message = tokio::select! {
            () = &mut closed => break,
            message = inbox.next() => match message {
                Some(message) => message,
                None => {
                    // The client fell behind and was dropped, with the
                    // subscriptions and control the other host thinks it
                    // holds. Closing the link makes it subscribe again and
                    // resync, as when the link itself falls behind.
                    peers.fell_behind(&host_id, generation);
                    break;
                }
            },
        };
        match message {
            Message::Binary(damage) => {
                if let Some(frame) = encode_frame(&damage) {
                    peers.emit_binary_on(&host_id, generation, frame);
                }
            }
            Message::Text(text) => {
                let Ok(event) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                let payload = event["payload"].clone();
                let (name, payload) = match event["event"].as_str() {
                    Some("terminal-control") => {
                        let Some(id) = payload["processId"].as_str() else {
                            continue;
                        };
                        let mut change = json!({"process_id":id});
                        sockets.stamp_control(client, id, &mut change);
                        ("terminal.control", change)
                    }
                    Some("terminal-lifecycle") => ("terminal.lifecycle", payload),
                    Some("terminal-client-request") => ("terminal.client_request", payload),
                    Some("conversation-events") => ("conversation.event", payload),
                    _ => continue,
                };
                peers.emit_on(&host_id, generation, name, Some(payload));
            }
            _ => {}
        }
    }
    sockets.disconnect_peer(client);
    let mut inner = peers.relay().lock();
    if inner.peer_clients.get(&host_id) == Some(&(generation, client)) {
        inner.peer_clients.remove(&host_id);
    }
}

/// `'P' 'T' 0x01`, the ID's length (u16 BE), the ID, then the damage frame
/// unchanged. The ID is the one inside the damage frame.
fn encode_frame(damage: &Bytes) -> Option<Bytes> {
    let process_id = crate::terminals::frames::damage_process_id(damage)?;
    let id = process_id.as_bytes();
    if id.is_empty() || id.len() > MAX_FRAME_ID {
        return None;
    }
    let mut frame = Vec::with_capacity(5 + id.len() + damage.len());
    frame.extend_from_slice(&FRAME_MAGIC);
    frame.extend_from_slice(&(id.len() as u16).to_be_bytes());
    frame.extend_from_slice(id);
    frame.extend_from_slice(damage);
    Some(Bytes::from(frame))
}

/// `client.upload {name, data}`: saves a file a paired host's browser
/// attached for one of this host's agents, and returns its path here.
/// The old method for hosts before streamed uploads, at most 10 MiB.
pub async fn upload(app: &App, params: Value) -> AppResult<Value> {
    let request: UploadRequest = parse(params)?;
    if request.name.is_empty() || request.name.encode_utf16().count() > 255 {
        return Err(bad_request("name must be 1 to 255 characters"));
    }
    // Base64 of the legacy upload limit, with room for padding.
    if request.data.len() > (crate::uploads::MAX_LEGACY_UPLOAD_BYTES / 3 + 1) * 4 {
        return Err(AppError::http(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body is too large",
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(request.data.as_bytes())
        .map_err(|_| bad_request("data must be base64"))?;
    if bytes.len() > crate::uploads::MAX_LEGACY_UPLOAD_BYTES {
        return Err(AppError::http(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body is too large",
        ));
    }
    let path = app
        .uploads
        .save(&request.name, &bytes)
        .await
        .map_err(crate::uploads::UploadError::into_app_error)?;
    Ok(Value::String(path.to_string_lossy().into_owned()))
}

fn upload_id(request: &UploadChunkRequest) -> AppResult<&str> {
    if request.id.is_empty() || request.id.len() > 64 {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            crate::uploads::UploadError::Unknown.to_string(),
        ));
    }
    Ok(&request.id)
}

/// `client.upload.begin {name, size?}`: starts a streamed upload on this
/// host owned by the calling peer and returns its session ID.
pub async fn upload_begin(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    let request: UploadBeginRequest = parse(params)?;
    if request.name.is_empty() || request.name.encode_utf16().count() > 255 {
        return Err(bad_request("name must be 1 to 255 characters"));
    }
    let id = app
        .uploads
        .begin_upload_for_peer(&request.name, request.size, &caller.host_id)
        .await
        .map_err(crate::uploads::UploadError::into_app_error)?;
    Ok(Value::String(id))
}

/// `client.upload.chunk {id, data}`: appends one bounded base64 chunk.
pub async fn upload_chunk(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    let request: UploadChunkRequest = parse(params)?;
    let id = upload_id(&request)?;
    let max_encoded = crate::uploads::MAX_UPLOAD_CHUNK_BYTES.div_ceil(3) * 4;
    if request.data.len() > max_encoded {
        return Err(crate::uploads::UploadError::ChunkTooLarge.into_app_error());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(request.data.as_bytes())
        .map_err(|_| bad_request("data must be base64"))?;
    if bytes.len() > crate::uploads::MAX_UPLOAD_CHUNK_BYTES {
        return Err(crate::uploads::UploadError::ChunkTooLarge.into_app_error());
    }
    app.uploads
        .append_upload_for_peer(id, &bytes, &caller.host_id)
        .await
        .map_err(crate::uploads::UploadError::into_app_error)?;
    Ok(Value::Null)
}

/// `client.upload.finish {id}`: commits a peer-owned streamed upload and
/// returns its path on this host.
pub async fn upload_finish(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    let request: UploadFinishRequest = parse(params)?;
    if request.id.is_empty() || request.id.len() > 64 {
        return Err(crate::uploads::UploadError::Unknown.into_app_error());
    }
    let path = app
        .uploads
        .finish_upload_for_peer(&request.id, &caller.host_id)
        .await
        .map_err(crate::uploads::UploadError::into_app_error)?;
    Ok(Value::String(path.to_string_lossy().into_owned()))
}

/// `client.upload.abort {id}`: ends a peer-owned streamed upload without
/// storing it. Idempotent for a missing session; another peer's session is
/// never touched.
pub async fn upload_abort(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    let request: UploadAbortRequest = parse(params)?;
    if !request.id.is_empty() && request.id.len() <= 64 {
        app.uploads
            .abort_upload_for_peer(&request.id, &caller.host_id)
            .await
            .map_err(crate::uploads::UploadError::into_app_error)?;
    }
    Ok(Value::Null)
}

/// Maximum raw video bytes per `client.figure_video.chunk` frame (base64
/// stays well under `MAX_FRAME_BYTES` = 16 MiB).
pub const MAX_VIDEO_RELAY_CHUNK_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
struct FigureVideoChunkRequest {
    sha256: String,
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    max_bytes: Option<usize>,
}

/// `client.figure_video.chunk {sha256, offset?, max_bytes?}`: reads one
/// bounded chunk of a stored figure video, preserving its MIME type and total
/// byte length so paired hosts can stream up to `MAX_VIDEO_BYTES` without
/// hitting JSON-only `client.api` or the 16 MiB frame ceiling.
pub async fn figure_video_chunk(app: &App, params: Value) -> AppResult<Value> {
    use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};

    let request: FigureVideoChunkRequest = parse(params)?;
    let (mut file, mime, total_bytes) = app
        .figures
        .videos
        .locate(&request.sha256)
        .await
        .ok_or_else(|| AppError::http(StatusCode::NOT_FOUND, "This video is no longer stored"))?;
    if request.offset > total_bytes {
        return Err(bad_request("offset exceeds video length"));
    }
    let want = request
        .max_bytes
        .unwrap_or(MAX_VIDEO_RELAY_CHUNK_BYTES)
        .clamp(1, MAX_VIDEO_RELAY_CHUNK_BYTES);
    file.seek(std::io::SeekFrom::Start(request.offset))
        .await
        .map_err(|_| AppError::http(StatusCode::INTERNAL_SERVER_ERROR, "Could not read video"))?;
    let mut buffer = Vec::with_capacity(want.min((total_bytes - request.offset) as usize));
    let mut limited = file.take(want as u64);
    limited
        .read_to_end(&mut buffer)
        .await
        .map_err(|_| AppError::http(StatusCode::INTERNAL_SERVER_ERROR, "Could not read video"))?;
    let next_offset = request.offset + buffer.len() as u64;
    let eof = next_offset >= total_bytes || buffer.is_empty();
    Ok(json!({
        "mime": mime,
        "totalBytes": total_bytes,
        "offset": request.offset,
        "eof": eof,
        "data": base64::engine::general_purpose::STANDARD.encode(&buffer),
    }))
}

/// `bots.read`: who this host's turned-on bots are and where they work.
/// Their instructions stay here.
pub async fn bots(app: &App) -> AppResult<Value> {
    let stored: Option<String> =
        sqlx::query_scalar("select value from settings where key = 'bots.v1'")
            .fetch_optional(app.db.read())
            .await?;
    let Some(stored) = stored else {
        return Ok(json!([]));
    };
    let Ok(settings) = serde_json::from_str::<Value>(&stored) else {
        tracing::warn!("the stored bot settings no longer read; no bots are shared");
        return Ok(json!([]));
    };
    let bots = settings["bots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|bot| bot["enabled"] == Value::Bool(true))
        .map(|bot| {
            let mut bot = bot.clone();
            bot["instructions"] = json!("");
            bot
        })
        .collect();
    Ok(Value::Array(bots))
}

pub fn percent_decode(segment: &str) -> String {
    percent_encoding::percent_decode_str(segment)
        .decode_utf8_lossy()
        .into_owned()
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod tests {
    use super::*;

    fn caller() -> PeerCaller {
        PeerCaller {
            host_id: "host_a".to_owned(),
            name: "workstation".to_owned(),
            generation: 1,
        }
    }

    async fn test_app() -> (tempfile::TempDir, App) {
        let data = tempfile::tempdir().expect("data directory");
        let config = crate::config::ServerConfig {
            data_dir: data.path().to_path_buf(),
            port: 45999,
            public_origin: "http://127.0.0.1:45999".to_owned(),
            owner_login: None,
            renderer_dir: data.path().join("renderer"),
            app_root: data.path().join("app"),
            browser_idle_retire: None,
            service_data_dir: false,
            listen: vec![[127, 0, 0, 1].into()],
            host_binary: data.path().join("patterm-host"),
            mcp_binary: data.path().join("patterm-mcp"),
            origin_from_env: false,
            supervised: false,
            history_home: crate::history::HistoryHome::Isolated(data.path().join("history-home")),
        };
        let access = crate::access::ServerAccess::load(data.path()).expect("access");
        let app = crate::app::AppState::build(config, access, crate::app::AppOverrides::default())
            .await
            .expect("app");
        (data, app)
    }

    #[tokio::test]
    async fn a_conversation_subscription_never_names_another_host() {
        let (_data, app) = test_app().await;
        let error = conversation(
            &app,
            &caller(),
            json!({ "process_id": "other:process_7", "subscribed": true }),
        )
        .await
        .expect_err("onward IDs are refused");
        assert!(error.to_string().contains(ONWARD), "{error}");
        let error = conversation(
            &app,
            &caller(),
            json!({ "process_id": "other:process_7", "subscribed": true, "window": true }),
        )
        .await
        .expect_err("a window never goes onward either");
        assert!(error.to_string().contains(ONWARD), "{error}");
        // An older host's refusal is what the caller's fallback recognises.
        let error = conversation(
            &app,
            &caller(),
            json!({ "process_id": "process_7", "subscribed": true, "later": true }),
        )
        .await
        .expect_err("unknown fields are refused");
        assert!(
            error.to_string().contains("unknown field `later`"),
            "{error}"
        );
        let error = conversation(
            &app,
            &caller(),
            json!({ "process_id": "process_7", "subscribed": true, "window": true,
                    "window_base": "f".repeat(65) }),
        )
        .await
        .expect_err("a base is a receipt");
        assert!(error.to_string().contains("window_base"), "{error}");
        // What a host from before deltas answers, which the caller tells
        // apart from a host from before windows.
        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code)]
        struct WindowsOnly {
            process_id: String,
            subscribed: bool,
            window: Option<bool>,
        }
        let error = parse::<WindowsOnly>(json!({
            "process_id": "process_7", "subscribed": true, "window": true, "window_base": ""
        }))
        .expect_err("refused");
        assert!(
            error.to_string().contains("unknown field `window_base`"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn history_picker_relay_admits_its_routes_and_never_goes_onward() {
        let (_data, app) = test_app().await;
        // An admitted picker route reaches the peer's router; this test host
        // has none, which is the admission seam.
        let error = api(
            &app,
            &caller(),
            json!({ "method": "GET", "path": "/api/projects/project_a/history" }),
        )
        .await
        .expect_err("the route is admitted");
        assert!(error.to_string().contains(NOT_AVAILABLE), "{error}");
        let error = api(
            &app,
            &caller(),
            json!({
                "method": "POST",
                "path": "/api/history/resume",
                "body": { "conversation_id": "conversation_1", "project_id": "project_a" }
            }),
        )
        .await
        .expect_err("the route is admitted");
        assert!(error.to_string().contains(NOT_AVAILABLE), "{error}");
        // Imports and management stay local.
        let error = api(
            &app,
            &caller(),
            json!({ "method": "POST", "path": "/api/history/import", "body": {} }),
        )
        .await
        .expect_err("imports are not relayed");
        assert!(error.to_string().contains(NOT_RELAYED), "{error}");
        // A second host's record in the body is refused before the router.
        for body in [
            json!({ "conversation_id": "other:conversation_1", "project_id": "project_a" }),
            json!({ "conversation_id": "conversation_1", "project_id": "other:project_b" }),
        ] {
            let error = api(
                &app,
                &caller(),
                json!({ "method": "POST", "path": "/api/history/resume", "body": body }),
            )
            .await
            .expect_err("onward IDs are refused");
            assert!(error.to_string().contains(ONWARD), "{error}");
        }
    }

    #[tokio::test]
    async fn streamed_upload_round_trips_and_bounds() {
        let (data, app) = test_app().await;
        let mut batch = Vec::new();
        for _ in 0..4 {
            batch.push(app.uploads.begin_upload("batch.zip", None).await.unwrap());
        }
        let fifth = app.uploads.begin_upload("fifth.zip", None);
        tokio::pin!(fifth);
        assert!(futures_util::poll!(&mut fifth).is_pending());
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut sending = Vec::new();
        for _ in 0..4 {
            sending.push(app.uploads.outbound_slot(deadline).await.unwrap());
        }
        let outbound = app.uploads.outbound_slot(deadline);
        tokio::pin!(outbound);
        assert!(futures_util::poll!(&mut outbound).is_pending());
        sending.pop();
        drop(outbound.await.unwrap());
        drop(sending);
        app.uploads.abort_upload(&batch.pop().unwrap()).await;
        batch.push(fifth.await.unwrap());
        for id in batch {
            app.uploads.abort_upload(&id).await;
        }
        let encoded = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let caller_a = caller();
        let caller_b = PeerCaller {
            host_id: "host_b".to_owned(),
            name: "other".to_owned(),
            generation: 1,
        };
        let id = upload_begin(&app, &caller_a, json!({ "name": "Bundle.zip", "size": 5 }))
            .await
            .expect("begin")
            .as_str()
            .expect("id")
            .to_owned();
        upload_chunk(
            &app,
            &caller_a,
            json!({ "id": id, "data": encoded(b"hello") }),
        )
        .await
        .expect("chunk");
        let path = upload_finish(&app, &caller_a, json!({ "id": id }))
            .await
            .expect("finish")
            .as_str()
            .expect("path")
            .to_owned();
        assert_eq!(std::fs::read(&path).expect("stored"), b"hello");
        assert!(
            path.starts_with(data.path().join("uploads").to_str().expect("UTF-8")),
            "{path}"
        );
        let error = upload_finish(&app, &caller_a, json!({ "id": id }))
            .await
            .expect_err("finished session is gone");
        assert_eq!(error.status_code().as_u16(), 404);

        let id = upload_begin(&app, &caller_a, json!({ "name": "aborted.bin" }))
            .await
            .expect("begin")
            .as_str()
            .expect("id")
            .to_owned();
        upload_chunk(
            &app,
            &caller_a,
            json!({ "id": id, "data": encoded(b"part") }),
        )
        .await
        .expect("chunk");
        upload_abort(&app, &caller_a, json!({ "id": id }))
            .await
            .expect("abort");
        assert!(
            upload_finish(&app, &caller_a, json!({ "id": id }))
                .await
                .is_err()
        );

        let error = upload_begin(
            &app,
            &caller_a,
            json!({ "name": "big.bin", "size": crate::uploads::MAX_UPLOAD_BYTES as u64 + 1 }),
        )
        .await
        .expect_err("declared size is bounded");
        assert_eq!(error.status_code().as_u16(), 413);
        let big_chunk = vec![0_u8; crate::uploads::MAX_UPLOAD_CHUNK_BYTES + 1];
        let error = upload_chunk(
            &app,
            &caller_a,
            json!({ "id": "missing", "data": encoded(&big_chunk) }),
        )
        .await
        .expect_err("chunk size is bounded");
        assert_eq!(error.status_code().as_u16(), 413);
        let legacy = upload(
            &app,
            json!({ "name": "legacy.txt", "data": encoded(b"legacy") }),
        )
        .await
        .expect("legacy upload")
        .as_str()
        .expect("path")
        .to_owned();
        assert_eq!(std::fs::read(&legacy).expect("stored"), b"legacy");

        // A declared length mismatch is refused both over and under.
        let id = upload_begin(&app, &caller_a, json!({ "name": "over.bin", "size": 5 }))
            .await
            .expect("begin")
            .as_str()
            .expect("id")
            .to_owned();
        let error = upload_chunk(
            &app,
            &caller_a,
            json!({ "id": id, "data": encoded(b"hello!") }),
        )
        .await
        .expect_err("over declared size");
        assert_eq!(error.status_code().as_u16(), 400);
        upload_abort(&app, &caller_a, json!({ "id": id }))
            .await
            .expect("abort over");
        let id = upload_begin(&app, &caller_a, json!({ "name": "under.bin", "size": 5 }))
            .await
            .expect("begin")
            .as_str()
            .expect("id")
            .to_owned();
        upload_chunk(
            &app,
            &caller_a,
            json!({ "id": id, "data": encoded(b"hell") }),
        )
        .await
        .expect("under declared size");
        let error = upload_finish(&app, &caller_a, json!({ "id": id }))
            .await
            .expect_err("under declared size refused");
        assert_eq!(error.status_code().as_u16(), 400);
        let error = upload_finish(&app, &caller_a, json!({ "id": id }))
            .await
            .expect_err("mismatch session removed");
        assert_eq!(error.status_code().as_u16(), 404);

        // Another peer cannot append, finish or abort this peer's session.
        let id = upload_begin(&app, &caller_a, json!({ "name": "owned.bin", "size": 5 }))
            .await
            .expect("begin")
            .as_str()
            .expect("id")
            .to_owned();
        for error in [
            upload_chunk(
                &app,
                &caller_b,
                json!({ "id": id, "data": encoded(b"hello") }),
            )
            .await
            .expect_err("other peer cannot append"),
            upload_finish(&app, &caller_b, json!({ "id": id }))
                .await
                .expect_err("other peer cannot finish"),
            upload_abort(&app, &caller_b, json!({ "id": id }))
                .await
                .expect_err("other peer cannot abort"),
        ] {
            assert_eq!(error.status_code().as_u16(), 404);
        }
        upload_chunk(
            &app,
            &caller_a,
            json!({ "id": id, "data": encoded(b"hello") }),
        )
        .await
        .expect("owner can still append");
        let path = upload_finish(&app, &caller_a, json!({ "id": id }))
            .await
            .expect("owner can still finish")
            .as_str()
            .expect("path")
            .to_owned();
        assert_eq!(std::fs::read(&path).expect("stored"), b"hello");

        // A local HTTP upload session is not visible to any peer either.
        let id = app
            .uploads
            .begin_upload("local.bin", None)
            .await
            .expect("local begin");
        let error = upload_chunk(&app, &caller_a, json!({ "id": id, "data": encoded(b"x") }))
            .await
            .expect_err("peer cannot touch local session");
        assert_eq!(error.status_code().as_u16(), 404);
        app.uploads
            .append_upload(&id, b"local")
            .await
            .expect("local append");
        let path = app.uploads.finish_upload(&id).await.expect("local finish");
        assert_eq!(std::fs::read(path).expect("stored"), b"local");

        // Local HTTP uploads enforce a declared Content-Length too.
        for declared in [4, 6] {
            let error = app
                .uploads
                .save_stream("local-mismatch.bin", Some(declared), Body::from("hello"))
                .await
                .expect_err("local declared mismatch");
            assert_eq!(error.into_app_error().status_code().as_u16(), 400);
        }
    }

    #[tokio::test]
    async fn paired_upload_streams_exact_bytes_between_isolated_hosts() {
        use crate::relay::client::{UploadTarget, upload_stream, upload_target};
        use tokio::time::Duration;

        let boot = move || async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let origin = format!("http://127.0.0.1:{port}");
            let data = tempfile::tempdir().expect("data directory");
            let config = crate::config::ServerConfig {
                data_dir: data.path().to_path_buf(),
                port,
                public_origin: origin.clone(),
                owner_login: None,
                renderer_dir: data.path().join("renderer"),
                app_root: data.path().join("app"),
                browser_idle_retire: None,
                service_data_dir: false,
                listen: vec![[127, 0, 0, 1].into()],
                host_binary: data.path().join("patterm-host"),
                mcp_binary: data.path().join("patterm-mcp"),
                origin_from_env: false,
                supervised: false,
                history_home: crate::history::HistoryHome::Isolated(
                    data.path().join("history-home"),
                ),
            };
            let access = crate::access::ServerAccess::load(data.path()).expect("access");
            let app =
                crate::app::AppState::build(config, access, crate::app::AppOverrides::default())
                    .await
                    .expect("app");
            app.db.migrate().await.expect("migrate");
            let routes = app.clone().into_router();
            crate::relay::start(&app.peers, app.sockets.clone(), routes.clone());
            app.peers.start(&app).await.expect("peers start");
            let server = tokio::spawn(async move {
                axum::serve(
                    listener,
                    routes.into_make_service_with_connect_info::<std::net::SocketAddr>(),
                )
                .await
                .expect("serve");
            });
            (data, app, port, origin, server)
        };

        let (data_a, app_a, _port_a, origin_a, server_a) = boot().await;
        let (data_b, app_b, _port_b, origin_b, server_b) = boot().await;
        crate::pairing::actions::rename(&app_a, "laptop")
            .await
            .expect("rename laptop");
        crate::pairing::actions::rename(&app_b, "workstation")
            .await
            .expect("rename workstation");
        let host_b_id = crate::pairing::hosts::identity(&app_b.db)
            .await
            .expect("identity")
            .host_id;
        let code = crate::pairing::actions::create_pairing_code(&app_b)
            .await
            .expect("pairing code")
            .code;
        crate::pairing::actions::pair(
            &app_a,
            patterm_protocol::hosts::PairHost {
                url: origin_b.clone(),
                code,
            },
        )
        .await
        .expect("pair");
        tokio::time::timeout(Duration::from_secs(5), async {
            while !app_a.peers.connected(&host_b_id) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("peer link connected");

        let peer = match upload_target(&app_a, None, Some("workstation"))
            .await
            .expect("target")
        {
            UploadTarget::Peer(peer) => peer,
            UploadTarget::Local => panic!("expected paired target"),
        };
        let uploads_b = data_b.path().join("uploads");
        let part_dir = uploads_b.join(".partial");
        let count_files = |dir: &std::path::Path| {
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
                        .count()
                })
                .unwrap_or(0)
        };

        // Many small HTTP frames coalesce over the real paired link, and
        // the bytes on the agent host match exactly.
        use std::io::{Cursor, Write as _};
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        archive
            .start_file(
                "source.bin",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
        for n in 0..177 {
            archive.write_all(&[n; 64 * 1024]).unwrap();
        }
        let synthetic = archive.finish().unwrap().into_inner();
        assert!(synthetic.len() > crate::uploads::MAX_INLINE_BYTES);
        let chunks: Vec<Result<Bytes, std::io::Error>> = synthetic
            .chunks(8 * 1024)
            .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
            .collect();
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!(
                "{origin_a}/api/upload?name=Bundle.zip&process_id=workstation%3Anew-conversation"
            ))
            .header("Origin", &origin_a)
            .header("Content-Type", "application/octet-stream")
            .body(reqwest::Body::wrap_stream(futures_util::stream::iter(
                chunks,
            )))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let reply = response.text().await.unwrap();
        assert!(status.is_success(), "{status} {reply}");
        let reply: Value = serde_json::from_str(&reply).unwrap();
        let path = reply["path"].as_str().unwrap();
        let file = app_b
            .uploads
            .describe(path, Some("Bundle.zip"))
            .await
            .unwrap();
        assert_eq!(file.mime, "application/zip");
        assert_eq!(file.size, synthetic.len() as u64);
        assert!(
            path.starts_with(uploads_b.to_str().expect("UTF-8")),
            "{path}"
        );
        assert_eq!(std::fs::read(path).expect("stored"), synthetic);
        assert!(!data_a.path().join("uploads").exists());
        assert_eq!(count_files(&part_dir), 0);

        // A partial coalesced chunk flushes before a slow body finishes.
        let first = Bytes::from_static(b"first flushed chunk");
        let rest = Bytes::from(vec![b'r'; 4096]);
        let all: Vec<u8> = first.iter().chain(rest.iter()).copied().collect();
        let first_len = first.len() as u64;
        use futures_util::StreamExt as _;
        let (resume, paused) = tokio::sync::oneshot::channel::<()>();
        let stream = futures_util::stream::once(async move { Ok::<_, std::io::Error>(first) })
            .chain(futures_util::stream::once(async move {
                paused.await.unwrap();
                Ok(rest)
            }));
        let slow_peer = peer.clone();
        let slow_app = app_a.clone();
        let slow_total = all.len() as u64;
        let task = tokio::spawn(async move {
            upload_stream(
                &slow_app,
                &slow_peer,
                "slow.bin",
                Some(slow_total),
                Body::from_stream(stream),
            )
            .await
        });
        let flushed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if std::fs::read_dir(&part_dir).is_ok_and(|entries| {
                    entries.flatten().any(|entry| {
                        std::fs::metadata(entry.path())
                            .is_ok_and(|metadata| metadata.len() >= first_len)
                    })
                }) {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or(false);
        assert!(
            flushed,
            "partial chunk should flush before the slow body ends"
        );
        resume.send(()).unwrap();
        let path = task.await.expect("join slow upload").expect("slow upload");
        assert_eq!(std::fs::read(&path).expect("stored"), all);

        // Declared length mismatches fail over the pair and leave no file.
        let before = count_files(&uploads_b);
        for declared in [4, 6] {
            let error = upload_stream(
                &app_a,
                &peer,
                "mismatch.bin",
                Some(declared),
                Body::from("hello"),
            )
            .await
            .expect_err("declared mismatch");
            assert_eq!(error.status_code().as_u16(), 400);
        }
        assert_eq!(count_files(&uploads_b), before);
        assert_eq!(count_files(&part_dir), 0);

        server_a.abort();
        server_b.abort();
    }

    #[tokio::test]
    async fn figure_video_chunk_streams_exact_bytes_and_mime() {
        let (dir, app) = test_app().await;
        // Minimal valid MP4 header (`ftypisom`) followed by multi-chunk payload.
        let mut video_bytes = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2".to_vec();
        video_bytes.extend((0..5000u32).map(|i| (i % 251) as u8));
        let source = dir.path().join("clip.mp4");
        std::fs::write(&source, &video_bytes).expect("write clip");
        let stored = app
            .figures
            .videos
            .from_file(&source, |_| true)
            .await
            .expect("store video");
        assert_eq!(stored.mime, "video/mp4");

        let mut received = Vec::new();
        let mut offset = 0u64;
        loop {
            let reply = figure_video_chunk(
                &app,
                json!({ "sha256": stored.sha256, "offset": offset, "max_bytes": 1024 }),
            )
            .await
            .expect("chunk");
            assert_eq!(reply["mime"], "video/mp4");
            assert_eq!(reply["totalBytes"], video_bytes.len() as u64);
            assert_eq!(reply["offset"], offset);
            let chunk = base64::engine::general_purpose::STANDARD
                .decode(reply["data"].as_str().expect("base64").as_bytes())
                .expect("decode");
            offset += chunk.len() as u64;
            received.extend_from_slice(&chunk);
            if reply["eof"].as_bool() == Some(true) {
                break;
            }
        }
        assert_eq!(received, video_bytes);

        let err = figure_video_chunk(
            &app,
            json!({ "sha256": stored.sha256, "offset": video_bytes.len() as u64 + 1 }),
        )
        .await
        .expect_err("out-of-range offset");
        assert_eq!(err.status_code().as_u16(), 400);

        let missing = figure_video_chunk(&app, json!({ "sha256": "0".repeat(64) }))
            .await
            .expect_err("missing video");
        assert_eq!(missing.status_code().as_u16(), 404);
    }
}
