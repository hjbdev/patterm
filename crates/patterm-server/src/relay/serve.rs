//! The executing host's side: what a paired host's owner UI runs here.
//!
//! - `client.api` runs one of [`allowlist::ROUTES`] through this server's
//!   own router, as the owner, so it answers exactly as it would a browser.
//! - `client.socket` runs one of [`allowlist::OPERATIONS`] as the paired
//!   host's socket client for its link generation, through the same control
//!   gate as a browser's request. That client hears its terminals' frames
//!   and events, which go back over the link.
//! - `client.tool` maps a TypeScript tool name to what replaced it.
//! - `client.upload` saves a file for one of this host's agents.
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

use super::allowlist::{self, Replacement};
use super::{NOT_AVAILABLE, NOT_RELAYED, ONWARD, ids};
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
struct ToolRequest {
    tool: String,
    #[serde(default)]
    arguments: Option<Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadRequest {
    name: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConversationRequest {
    process_id: String,
    subscribed: bool,
    #[serde(default)]
    snapshot: Option<bool>,
}

fn bad_request(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::BAD_REQUEST, message.into())
}

fn forbidden(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::FORBIDDEN, message.into())
}

fn parse<T: for<'de> Deserialize<'de>>(params: Value) -> laravel::Result<T> {
    serde_json::from_value(params).map_err(|error| bad_request(error.to_string()))
}

/// `client.api {method, path, query?, body?}`.
pub async fn api(peers: &Peers, caller: &PeerCaller, params: Value) -> laravel::Result<Value> {
    let request: ApiRequest = parse(params)?;
    let (path, raw_query) = match request.path.split_once('?') {
        Some((path, query)) => (path.to_owned(), Some(query.to_owned())),
        None => (request.path.clone(), None),
    };
    if raw_query.is_some() {
        return Err(bad_request("Send the query as `query`."));
    }
    let method = request.method.to_ascii_uppercase();
    let Some((_, segments)) = allowlist::route_for(&method, &path) else {
        return Err(forbidden(NOT_RELAYED));
    };
    for (_, segment) in &segments {
        if percent_decode(segment).contains(':') {
            return Err(bad_request(ONWARD));
        }
    }
    let query = request.query.unwrap_or_default();
    let query_value = Value::Object(query.clone());
    if ids::routes_onward(&query_value) || request.body.as_ref().is_some_and(ids::routes_onward) {
        return Err(bad_request(ONWARD));
    }
    run_route(peers, caller, &method, &path, &query, request.body).await
}

/// Runs an allowed route through this server's router, as the owner.
async fn run_route(
    peers: &Peers,
    caller: &PeerCaller,
    method: &str,
    path: &str,
    query: &Map<String, Value>,
    body: Option<Value>,
) -> laravel::Result<Value> {
    let Some(router) = peers.relay().router.get().cloned() else {
        return Err(laravel::abort_with(
            StatusCode::SERVICE_UNAVAILABLE,
            NOT_AVAILABLE,
        ));
    };
    let config = laravel::resolve::<crate::config::ServerConfig>().await?;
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
    let response = router
        .oneshot(request)
        .await
        .map_err(|never| match never {})?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), crate::pairing::MAX_FRAME_BYTES)
        .await
        .map_err(|_| {
            laravel::abort_with(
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
        return Err(laravel::abort_with(status, message));
    }
    // A fault here was reported where it happened, by the route; the other
    // host shows only that the request failed.
    Err(laravel::abort_with(status, "Server Error"))
}

/// `client.socket {op, args}`.
pub async fn socket(peers: &Peers, caller: &PeerCaller, params: Value) -> laravel::Result<Value> {
    let request: SocketRequest = parse(params)?;
    run_socket(peers, caller, &request.op, request.args).await
}

async fn run_socket(
    peers: &Peers,
    caller: &PeerCaller,
    op: &str,
    args: Value,
) -> laravel::Result<Value> {
    if !allowlist::operation_allowed(op) {
        return Err(forbidden(NOT_RELAYED));
    }
    if !args.is_object() {
        return Err(bad_request("args must be an object"));
    }
    if ids::routes_onward(&args) {
        return Err(bad_request(ONWARD));
    }
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return Err(laravel::abort_with(
            StatusCode::SERVICE_UNAVAILABLE,
            NOT_AVAILABLE,
        ));
    };
    let client = peer_client(peers, &sockets, caller)?;
    sockets.run(client, op, args).await
}

/// `client.conversation {process_id, subscribed, snapshot?}`: subscribes this
/// host's peer client to the agent, so its conversation events cross the
/// link. The same subscribe operation runs here as for a local browser.
pub async fn conversation(
    peers: &Peers,
    caller: &PeerCaller,
    params: Value,
) -> laravel::Result<Value> {
    let request: ConversationRequest = parse(params)?;
    let mut args = json!({
        "process_id": request.process_id,
        "subscribed": request.subscribed,
    });
    if let Some(snapshot) = request.snapshot {
        args["snapshot"] = Value::Bool(snapshot);
    }
    if ids::routes_onward(&args) {
        return Err(bad_request(ONWARD));
    }
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return Err(laravel::abort_with(
            StatusCode::SERVICE_UNAVAILABLE,
            NOT_AVAILABLE,
        ));
    };
    let client = peer_client(peers, &sockets, caller)?;
    sockets.run(client, "patterm:agent:subscribe", args).await
}

/// This host's socket client for the caller's link generation, connected
/// only while that generation is current. Closing it releases the control
/// and subscriptions it held.
fn peer_client(peers: &Peers, sockets: &Sockets, caller: &PeerCaller) -> laravel::Result<ClientId> {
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
        return selected
            .ok_or_else(|| laravel::abort_with(StatusCode::CONFLICT, "The link closed."));
    }
    let peers = peers.clone();
    let sockets = sockets.clone();
    let host_id = caller.host_id.clone();
    let generation = caller.generation;
    laravel::task::spawn(forward(peers, sockets, host_id, generation, client, inbox));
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
                    Some("terminal-control") => (
                        "terminal.control",
                        json!({
                            "process_id": payload["processId"],
                            "controlling": payload["controlling"],
                        }),
                    ),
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

/// `client.tool {tool, arguments}`: a TypeScript tool name, run as what
/// replaced it on the Rust server.
pub async fn tool(peers: &Peers, caller: &PeerCaller, params: Value) -> laravel::Result<Value> {
    let request: ToolRequest = parse(params)?;
    let Some(entry) = allowlist::tool(&request.tool) else {
        return Err(forbidden("This tool is not available to another host."));
    };
    let mut arguments = request.arguments.unwrap_or_default();
    if ids::routes_onward(&Value::Object(arguments.clone())) {
        return Err(bad_request(ONWARD));
    }
    match entry.replacement {
        Replacement::NotYet(_) => Err(laravel::abort_with(
            StatusCode::SERVICE_UNAVAILABLE,
            NOT_AVAILABLE,
        )),
        Replacement::Socket(op) => run_socket(peers, caller, op, Value::Object(arguments)).await,
        Replacement::Route(method, pattern) => {
            let tool = request.tool.clone();
            let path = allowlist::fill(pattern, |name| {
                let key = match name {
                    "tool" => return Some(tool.clone()),
                    "process" => "process_id",
                    "project" => "project_id",
                    "worktree" => "worktree_id",
                    "bot" => "bot_id",
                    "sha256" => "sha256",
                    "server" | "label" => "id",
                    "routine" => "routine_id",
                    "run" => "run_id",
                    "task" => "task_id",
                    other => other,
                };
                match arguments.remove(key)? {
                    Value::String(text) => Some(text),
                    other => Some(other.to_string()),
                }
            })
            .ok_or_else(|| {
                laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("invalid arguments for {}", request.tool),
                )
            })?;
            if matches!(method, "GET" | "DELETE") {
                run_route(peers, caller, method, &path, &arguments, None).await
            } else {
                run_route(
                    peers,
                    caller,
                    method,
                    &path,
                    &Map::new(),
                    Some(Value::Object(arguments)),
                )
                .await
            }
        }
    }
}

/// `client.upload {name, data}`: saves a file a paired host's browser
/// attached for one of this host's agents, and returns its path here.
pub async fn upload(params: Value) -> laravel::Result<Value> {
    let request: UploadRequest = parse(params)?;
    if request.name.is_empty() || request.name.encode_utf16().count() > 255 {
        return Err(bad_request("name must be 1 to 255 characters"));
    }
    // Base64 of the largest upload, with room for padding.
    if request.data.len() > (crate::uploads::MAX_UPLOAD_BYTES / 3 + 1) * 4 {
        return Err(laravel::abort_with(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body is too large",
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(request.data.as_bytes())
        .map_err(|_| bad_request("data must be base64"))?;
    if bytes.len() > crate::uploads::MAX_UPLOAD_BYTES {
        return Err(laravel::abort_with(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body is too large",
        ));
    }
    let uploads = laravel::resolve::<crate::uploads::Uploads>().await?;
    let path = uploads
        .save(&request.name, &bytes)
        .await
        .map_err(|error| match error {
            crate::uploads::UploadError::Io(error) => laravel::Error::from(error),
            refused => laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, refused.to_string()),
        })?;
    Ok(Value::String(path.to_string_lossy().into_owned()))
}

/// `bots.read`: who this host's turned-on bots are and where they work.
/// Their instructions stay here.
pub async fn bots() -> laravel::Result<Value> {
    let stored: Option<String> = laravel::db::connection(crate::database::APP_READ)?
        .query("select value from settings where key = 'bots.v1'")
        .scalar()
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

/// A seam waiting for M4 part 2.
pub fn not_available() -> laravel::Error {
    laravel::abort_with(StatusCode::SERVICE_UNAVAILABLE, NOT_AVAILABLE)
}

pub fn percent_decode(segment: &str) -> String {
    percent_encoding::percent_decode_str(segment)
        .decode_utf8_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller() -> PeerCaller {
        PeerCaller {
            host_id: "host_a".to_owned(),
            name: "workstation".to_owned(),
            generation: 1,
        }
    }

    #[tokio::test]
    async fn a_conversation_subscription_never_names_another_host() {
        let peers = Peers::default();
        let error = conversation(
            &peers,
            &caller(),
            json!({ "process_id": "other:process_7", "subscribed": true }),
        )
        .await
        .expect_err("onward IDs are refused");
        assert!(error.to_string().contains(ONWARD), "{error}");
    }

    #[tokio::test]
    async fn history_picker_relay_admits_its_routes_and_never_goes_onward() {
        let peers = Peers::default();
        // An admitted picker route reaches the peer's router; this test host
        // has none, which is the admission seam.
        let error = api(
            &peers,
            &caller(),
            json!({ "method": "GET", "path": "/api/projects/project_a/history" }),
        )
        .await
        .expect_err("the route is admitted");
        assert!(error.to_string().contains(NOT_AVAILABLE), "{error}");
        let error = api(
            &peers,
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
            &peers,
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
                &peers,
                &caller(),
                json!({ "method": "POST", "path": "/api/history/resume", "body": body }),
            )
            .await
            .expect_err("onward IDs are refused");
            assert!(error.to_string().contains(ONWARD), "{error}");
        }
    }
}
