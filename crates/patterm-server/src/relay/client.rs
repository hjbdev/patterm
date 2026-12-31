//! This host's side: a browser's request that names a paired host's
//! record, such as `devbox:process_7`, runs on that host.
//!
//! - Typed routes in [`allowlist::ROUTES`] go as `client.api` ([`routes`],
//!   a middleware on the signed-in API). A route about a host as a whole,
//!   such as its settings, names it with `?host=<name>`.
//! - Socket operations in [`allowlist::OPERATIONS`] go as `client.socket`
//!   ([`socket`]), in the browser's own lane. A controller-gated operation
//!   is sent only by the browser here that controls the process; the other
//!   host checks its own control again.
//! - Uploads go as chunked `client.upload.*` calls ([`upload_stream`]); an
//!   older host gets the legacy `client.upload` for files up to 10 MiB.
//!
//! IDs are unqualified for the other host and its reply's are qualified
//! again (`ids`). Failures follow PEER-V3's status mapping.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use futures_util::StreamExt as _;
use patterm_protocol::agents::{
    AgentConversation, AgentSubscribe, AgentSubscribed, ConversationSync,
};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use super::allowlist;
use super::ids::{self, View};
use super::serve::percent_decode;
use super::{
    NOT_RELAYED, Names, RELAY_TIMEOUT, UPLOAD_TIMEOUT, conversations, names, terminals, view,
};
use crate::agents::PeerWindow;
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::pairing::{PeerError, Peers};
use crate::socket::{Caller, RemoteGrant};
use crate::uploads::{
    MAX_UPLOAD_CHUNK_BYTES, UPLOAD_IDLE_TIMEOUT, UPLOAD_TOTAL_TIMEOUT, UploadError,
};

/// A request body the typed API reads: at most 1 MiB, as `ApiJson`.
const MAX_BODY: usize = 1024 * 1024;
/// Begin may wait for a free slot, finish commits under the store lock.
const UPLOAD_COMMIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// Best-effort abort after a failed or cancelled upload.
const UPLOAD_ABORT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Small HTTP body frames coalesce into ~1 MiB relayed chunks, bounded by
/// the peer method's 2 MiB maximum.
const RELAY_CHUNK_BYTES: usize = MAX_UPLOAD_CHUNK_BYTES / 2;
/// Flush a partial chunk promptly on a slow uplink, well before a peer
/// upload session's idle timeout.
const RELAY_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// The paired host a request names, if any: by its records' qualified IDs
/// or by `host`. A request naming two hosts is refused.
fn target<'n>(
    names: &'n Names,
    found: &[String],
    host: Option<&str>,
) -> AppResult<Option<(&'n str, &'n str)>> {
    let mut chosen: Option<(&str, &str)> = None;
    let mut pick = |name: &str| -> AppResult<()> {
        if name == names.me {
            return Ok(());
        }
        let Some(peer) = names.host_named(name) else {
            return Ok(());
        };
        match chosen {
            Some((current, _)) if current != peer.0 => Err(AppError::http(
                StatusCode::BAD_REQUEST,
                "A request cannot name records on two hosts.",
            )),
            _ => {
                chosen = Some(peer);
                Ok(())
            }
        }
    };
    if let Some(host) = host.map(str::trim).filter(|host| !host.is_empty()) {
        if host != names.me && names.host_named(host).is_none() {
            return Err(AppError::http(
                StatusCode::BAD_REQUEST,
                format!("No paired host is called {host}."),
            ));
        }
        pick(host)?;
    }
    for name in found {
        pick(name)?;
    }
    Ok(chosen)
}

/// History reads and resume name records on one owning host. A stale
/// selection whose host was unpaired must not fall back to this host;
/// opaque message anchors and search text are never inspected here.
fn reject_unknown_history_owners(
    names: &Names,
    path: &str,
    segments: &[(&str, String)],
    query: &Map<String, Value>,
    body: Option<&Value>,
) -> AppResult<()> {
    if !matches!(
        path,
        "/api/projects/{project}/history"
            | "/api/projects/{project}/history/search"
            | "/api/projects/{project}/history/families"
            | "/api/projects/{project}/media"
            | "/api/projects/{project}/media/{sha256}"
            | "/api/history/conversations/{conversation}"
            | "/api/history/resume"
            | "/api/search"
    ) {
        return Ok(());
    }
    let mut values = Vec::new();
    if let Some((_, project)) = segments.iter().find(|(key, _)| *key == "project") {
        values.push(project.as_str());
    }
    if let Some((_, conversation)) = segments.iter().find(|(key, _)| *key == "conversation") {
        values.push(conversation.as_str());
    }
    if let Some(Value::String(session)) = query.get("session_id") {
        values.push(session.as_str());
    }
    if path == "/api/search"
        && let Some(Value::String(project)) = query.get("project_id")
    {
        values.push(project.as_str());
    }
    if path == "/api/history/resume"
        && let Some(Value::Object(fields)) = body
    {
        for key in ["conversation_id", "project_id", "replace_process_id"] {
            if let Some(Value::String(value)) = fields.get(key) {
                values.push(value.as_str());
            }
        }
    }
    for value in values {
        if let Some((host, _)) = value.split_once(':')
            && !host.is_empty()
            && host != names.me
            && names.host_named(host).is_none()
        {
            return Err(AppError::http(
                StatusCode::BAD_REQUEST,
                format!("No paired host is called {host}."),
            ));
        }
    }
    Ok(())
}

fn client_timeout(method: &str, path: &str) -> std::time::Duration {
    // Match the clients' launch budget. The peer caps admission at 120s,
    // but once admitted it can spend 120s starting and another 120s
    // reconciling a lost reply.
    match (method, path) {
        ("POST", "/api/agents" | "/api/history/resume") => std::time::Duration::from_secs(300),
        _ => RELAY_TIMEOUT,
    }
}

/// HTML figure and MCP App routes carry opaque snapshots, template data, tool
/// arguments, and resource URIs: route strictly by the explicit `host`
/// parameter / path segment and never rewrite IDs inside request or response JSON.
fn is_mcp_app_route(path: &str) -> bool {
    matches!(
        path,
        "/api/figures/{sha256}"
            | "/api/figures/{sha256}/document"
            | "/api/figure-templates/page"
            | "/api/figure-templates/example"
            | "/api/settings/figure-templates"
            | "/api/mcp-apps/{sha256}"
            | "/api/mcp-apps/{sha256}/tools/call"
            | "/api/mcp-apps/{sha256}/resources/read"
    )
}

fn client_reply(view: &View, path: &str, reply: Value) -> Value {
    // HTML figure pages, MCP App snapshots/bridge replies, and template
    // examples contain arbitrary, schema-validated JSON. Even fields named
    // project_id or sha256 belong to the figure or MCP payload.
    match path {
        "/api/figures/{sha256}"
        | "/api/figures/{sha256}/document"
        | "/api/figure-templates/page"
        | "/api/figure-templates/example"
        | "/api/settings/figure-templates"
        | "/api/mcp-apps/{sha256}"
        | "/api/mcp-apps/{sha256}/tools/call"
        | "/api/mcp-apps/{sha256}/resources/read" => reply,
        // Integrated payloads use typed transforms: native row IDs and
        // harness payloads are opaque, while the owning process and stored
        // transcript image hashes are qualified.
        "/api/agents/{process}/conversation" => view.qualify_integrated_conversation(reply),
        "/api/agents/{process}/older" => view.qualify_older_page(reply),
        "/api/agents/{process}/tasks/{task}/output" => view.qualify_task_output(reply),
        // History payloads reuse ID-like names inside provider metadata and
        // native message anchors, so only their typed record fields change.
        "/api/projects/{project}/history" => view.qualify_history_list(reply),
        "/api/projects/{project}/history/search" => view.qualify_history_search(reply),
        "/api/projects/{project}/history/families" => view.qualify_history_families(reply),
        "/api/history/conversations/{conversation}" => view.qualify_history_page(reply),
        "/api/history/resume" => view.qualify_history_resumed(reply),
        "/api/projects/{project}/media" => view.qualify_media_list(reply),
        "/api/projects/{project}/media/{sha256}" => reply,
        "/api/search" => view.qualify_search(reply),
        _ => {
            let mut qualified = view.qualify(reply);
            stamp_sandbox_hosts(&mut qualified, &view.peer, path);
            qualified
        }
    }
}

fn stamp_sandbox_hosts(value: &mut Value, peer: &str, path: &str) {
    let stamp_one = |obj: &mut Map<String, Value>| {
        let is_workspace = obj.get("providerLabel").is_some() && obj.get("spriteName").is_some();
        let is_git_status = obj.get("sandboxId").is_some()
            && obj.get("assignedBranch").is_some()
            && obj.get("repoPath").is_some();
        if is_workspace || is_git_status {
            obj.insert("host".to_owned(), Value::String(peer.to_owned()));
        }
    };
    if !path.starts_with("/api/sandboxes") {
        return;
    }
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    stamp_one(obj);
    if let Some(sandbox) = obj.get_mut("sandbox").and_then(Value::as_object_mut) {
        stamp_one(sandbox);
    }
    if let Some(status) = obj.get_mut("status").and_then(Value::as_object_mut) {
        stamp_one(status);
    }
    if let Some(items) = obj.get_mut("sandboxes").and_then(Value::as_array_mut) {
        for item in items {
            if let Some(item_obj) = item.as_object_mut() {
                stamp_one(item_obj);
            }
        }
    }
}

/// Runs an allowed typed route on the paired host it names. Others pass.
pub async fn routes(State(app): State<App>, request: Request, next: Next) -> AppResult<Response> {
    // A request `client.api` already relayed terminates at this host's owner
    // router. It must never choose another destination.
    if request
        .extensions()
        .get::<super::serve::Relayed>()
        .is_some()
    {
        return Ok(next.run(request).await);
    }
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let Some((route, segments)) = allowlist::route_for(&method, &path) else {
        return Ok(next.run(request).await);
    };
    let mut query = Map::new();
    if let Some(raw) = request.uri().query() {
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            query.insert(key.into_owned(), Value::String(value.into_owned()));
        }
    }
    let segments: Vec<(&'static str, String)> = segments
        .into_iter()
        .map(|(name, value)| (name, percent_decode(value)))
        .collect();
    let mut found = Vec::new();
    for (name, value) in &segments {
        if is_record_segment(name)
            && let Some((host, _)) = value.split_once(':')
        {
            found.push(host.to_owned());
        }
    }
    ids::prefixes(&Value::Object(query.clone()), &mut found);
    let host = query.get("host").and_then(Value::as_str).map(str::to_owned);
    let names = names(&app).await?;
    reject_unknown_history_owners(&names, route.path, &segments, &query, None)?;
    if names.peers.is_empty() {
        let _ = target(&names, &[], host.as_deref())?;
        let mut request = request;
        // History resume names its owner in the body; parse it here so a
        // stale qualified owner is refused even when no peers remain.
        if method == "POST" && route.path == "/api/history/resume" {
            let (parts, body) = request.into_parts();
            let bytes = axum::body::to_bytes(body, MAX_BODY).await.map_err(|_| {
                AppError::http(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")
            })?;
            let parsed = if bytes.is_empty() {
                None
            } else {
                serde_json::from_slice(&bytes).ok()
            };
            reject_unknown_history_owners(&names, route.path, &segments, &query, parsed.as_ref())?;
            request = Request::from_parts(parts, Body::from(bytes));
        }
        if host.as_deref() == Some(names.me.as_str()) {
            strip_host(request.uri_mut());
        }
        return Ok(next.run(request).await);
    }
    // Only a request that names a paired host needs its body here.
    let (mut parts, body) = request.into_parts();
    let (body, forward_body) = if matches!(parts.method.as_str(), "GET" | "HEAD" | "OPTIONS") {
        (None, body)
    } else {
        let bytes = axum::body::to_bytes(body, MAX_BODY).await.map_err(|_| {
            AppError::http(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")
        })?;
        let parsed = if bytes.is_empty() {
            None
        } else {
            serde_json::from_slice(&bytes).ok()
        };
        if !is_mcp_app_route(route.path)
            && let Some(parsed) = &parsed
        {
            ids::prefixes(parsed, &mut found);
        }
        (parsed, Body::from(bytes))
    };
    reject_unknown_history_owners(&names, route.path, &segments, &query, body.as_ref())?;
    let Some((name, host_id)) = target(&names, &found, host.as_deref())? else {
        if host.as_deref() == Some(names.me.as_str()) {
            // `host` naming this host is this host.
            strip_host(&mut parts.uri);
        }
        let request = Request::from_parts(parts, forward_body);
        return Ok(next.run(request).await);
    };
    let view = view(&app.db, name, host_id, &names.me).await?;
    let remote_path = allowlist::fill(route.path, |param| {
        let value = segments
            .iter()
            .find(|(name, _)| *name == param)
            .map(|(_, value)| value.as_str())?;
        Some(match param {
            "project" => view.unqualify_project(value),
            // Content hashes may be raw (with `?host=` naming the owning host)
            // or qualified with a host prefix. Never add this host's prefix.
            "sha256" if !value.contains(':') => value.to_owned(),
            param if is_record_segment(param) => view.unqualify_id(value),
            _ => value.to_owned(),
        })
    })
    .ok_or_else(|| AppError::http(StatusCode::NOT_FOUND, "Not Found"))?;
    query.remove("host");
    let mut params = json!({
        "method": method,
        "path": remote_path,
        "query": view.unqualify(Value::Object(query)),
    });
    if let Some(body) = body {
        params["body"] = if is_mcp_app_route(route.path) {
            body
        } else {
            view.unqualify(body)
        };
    }
    let timeout = client_timeout(route.method, route.path);
    let reply = {
        let _lent = app.in_flight.lend_place();
        app.peers
            .request(host_id, "client.api", Some(params), timeout)
            .await
    }
    .map_err(|error| error.for_owner(name))?;
    let mut response = axum::Json(client_reply(&view, route.path, reply)).into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// Path segments that hold a record's ID.
fn is_record_segment(name: &str) -> bool {
    matches!(
        name,
        "project"
            | "process"
            | "worktree"
            | "conversation"
            | "sha256"
            | "bot"
            | "sandbox"
            | "retrieval"
    )
}

fn strip_host(uri: &mut axum::http::Uri) {
    let Some(query) = uri.query() else {
        return;
    };
    let kept: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key != "host")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let mut encoded = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in &kept {
        encoded.append_pair(key, value);
    }
    let query = encoded.finish();
    let path = uri.path();
    let rebuilt = if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    };
    if let Ok(rebuilt) = rebuilt.parse() {
        *uri = rebuilt;
    }
}

/// Fetches a paired host's stored MCP App CSP so `/mcp-app-frame/{sha256}?host=`
/// can enforce the app's declared allowlist via HTTP header.
pub async fn mcp_app_csp(
    app: &App,
    host: &str,
    sha256: &str,
) -> Option<patterm_protocol::figures::McpAppCsp> {
    if !crate::figures::is_sha256(sha256) {
        return None;
    }
    let names = names(app).await.ok()?;
    let (_, host_id) = target(&names, &[], Some(host)).ok()??;
    let params = json!({
        "method": "GET",
        "path": format!("/api/mcp-apps/{sha256}"),
        "query": {},
    });
    let reply = {
        let _lent = app.in_flight.lend_place();
        app.peers
            .request(host_id, "client.api", Some(params), RELAY_TIMEOUT)
            .await
    }
    .ok()?;
    serde_json::from_value::<patterm_protocol::figures::StoredMcpAppFigure>(reply)
        .ok()
        .map(|stored| stored.csp)
}

/// Why a paired host's process can't be written to while its host is away.
/// Control here ends with the link, so the gate alone would ask for a takeover
/// that can't happen.
pub async fn away(app: &App, process_id: &str) -> Option<String> {
    let (name, _) = process_id.split_once(':')?;
    let names = names(app).await.ok()?;
    let (name, host_id) = names.host_named(name)?;
    (!app.peers.connected(host_id)).then(|| PeerError::NotConnected.message(name))
}

/// A browser's socket operation that names a paired host's process, run
/// there. `None` for one that doesn't, which runs here. Errors are the
/// message the browser sees (socket relays are message-only).
pub async fn socket(caller: &Caller, channel: &str, args: &Value) -> Option<Result<Value, String>> {
    let mut found = Vec::new();
    ids::prefixes(args, &mut found);
    if found.is_empty() {
        return None;
    }
    let app = &caller.app;
    let peers = &app.peers;
    let names = match names(app).await {
        Ok(names) => names,
        Err(error) => return Some(Err(fault(&error))),
    };
    let (name, host_id) = match target(&names, &found, None) {
        Ok(Some(found)) => found,
        Ok(None) => return None,
        Err(error) => return Some(Err(error.to_string())),
    };
    if channel != "patterm:agent:subscribe" && !allowlist::operation_allowed(channel) {
        return Some(Err(NOT_RELAYED.to_owned()));
    }
    // A controller-gated operation goes only from the browser here that
    // controls the process; the other host checks its own control again.
    let needs_control = matches!(
        caller.sockets.operation(channel),
        Some((_, crate::socket::Access::Controller))
    ) || channel == "patterm:voice:start";
    let mut gated = None;
    if needs_control {
        let Some(process_id) = args["process_id"].as_str() else {
            return Some(Err("process_id is required".to_owned()));
        };
        let subject = crate::socket::Controlled::of(app, channel, process_id);
        if let Err(error) = caller
            .sockets
            .check_control(caller.client, process_id, subject)
        {
            return Some(Err(error.to_string()));
        }
        // Fenced before the request leaves: a refusal that a newer owner or
        // link overtakes must not end that owner's control.
        let fence = caller.sockets.control_fence(process_id);
        gated = Some((process_id, subject, fence, peers.generation(host_id)));
    }
    let view = match view(&app.db, name, host_id, &names.me).await {
        Ok(view) => view,
        Err(error) => return Some(Err(fault(&error))),
    };
    let relay = Relay {
        peers,
        host_id,
        name,
        view: &view,
    };
    let result = match channel {
        "patterm:agent:subscribe" => relay.conversation(caller, args).await,
        "patterm:terminal:subscribe" => relay.subscribe(caller, args).await,
        "patterm:terminal:take-control" => relay.take_control(caller, args).await,
        _ => relay.send(channel, args.clone()).await,
    };
    // The host that runs the process refused what this host let through, so
    // this host's control of it lapsed there (another viewer took it, or the
    // link was replaced). Its own push may arrive late or not at all: stop
    // counting the control here now, so the caller offers Take control.
    if let (Err(message), Some((process_id, subject, fence, generation))) = (&result, gated)
        && crate::socket::Controlled::is_refusal(message)
    {
        caller
            .sockets
            .refused_by_owner(caller.client, process_id, fence, || {
                generation
                    .is_some_and(|generation| super::current_name(peers, host_id, generation, name))
            });
        return Some(Err(subject.required().to_owned()));
    }
    Some(result)
}

struct Relay<'a> {
    peers: &'a Peers,
    host_id: &'a str,
    name: &'a str,
    view: &'a View,
}

impl Relay<'_> {
    async fn send(&self, op: &str, args: Value) -> Result<Value, String> {
        self.send_on(op, args).await.map(|(reply, _)| reply)
    }

    /// Also gives the link generation that answered, to fence what the
    /// reply grants on it.
    async fn send_on(&self, op: &str, args: Value) -> Result<(Value, u64), String> {
        let generation = self
            .peers
            .generation(self.host_id)
            .ok_or_else(|| PeerError::NotConnected.message(self.name))?;
        if !self.current(generation) {
            return Err(PeerError::NotConnected.message(self.name));
        }
        let reply = self
            .peers
            .request_via(
                self.host_id,
                generation,
                "client.socket",
                Some(json!({ "op": op, "args": self.view.unqualify(args) })),
                RELAY_TIMEOUT,
            )
            .await
            .map_err(|error| socket_message(error, self.name))?;
        Ok((self.view.qualify(reply), generation))
    }

    /// Whether the generation that answered is still the host's link: once
    /// it closes, the other host has forgotten what it granted on it.
    fn current(&self, generation: u64) -> bool {
        super::current_name(self.peers, self.host_id, generation, self.name)
    }

    /// A browser here subscribes to a paired host's Integrated conversation.
    /// The remote peer's socket client holds the subscription; this host
    /// passes its events to the browsers watching the qualified process.
    async fn conversation(&self, caller: &Caller, args: &Value) -> Result<Value, String> {
        let request: AgentSubscribe =
            serde_json::from_value(args.clone()).map_err(|error| error.to_string())?;
        let process_id = request.process_id.clone();
        // All browsers here share one peer subscription. Use the same turn
        // as reconnect and the deferred final-viewer cleanup.
        let raw = self.view.unqualify_id(&process_id);
        let gate = terminals::subscription_gate(self.peers, self.host_id, &raw);
        let _turn = gate.lock().await;
        let sockets = &caller.sockets;
        if !request.subscribed {
            // Local membership goes first: an offline or replaced link must
            // not leave a subscriber that reconnects later. The owning host
            // decides control; this branch never hands it to another viewer.
            let released = conversations::leave(self.peers, caller.client, &process_id);
            if released && let Some(generation) = self.peers.generation(self.host_id) {
                let _ = self
                    .send_conversation_on(
                        generation,
                        self.view.unqualify_id(&process_id),
                        false,
                        None,
                    )
                    .await;
            }
            return serde_json::to_value(AgentSubscribed {
                sync: None,
                controlling: false,
                conversation: None,
                snapshot_error: None,
                wake_error: None,
            })
            .map_err(|error| error.to_string());
        }
        let generation = self
            .peers
            .generation(self.host_id)
            .ok_or_else(|| PeerError::NotConnected.message(self.name))?;
        if !self.current(generation) {
            return Err(PeerError::NotConnected.message(self.name));
        }
        let added = sockets
            .subscribe_remote(caller.client, &process_id, || self.current(generation))
            .map_err(|error| error.to_string())?;
        conversations::remember(self.peers, &process_id);
        // A bundled read never wakes the agent, as locally. Receipts are
        // this host's, over the qualified window, so the other host's raw
        // IDs never reach a browser inside a compressed payload.
        let bundled = request.sync.is_some() && request.snapshot != Some(true);
        let reply = if bundled {
            self.window_on(generation, raw).await
        } else {
            self.send_conversation_on(generation, raw, true, request.snapshot)
                .await
        };
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                if added {
                    sockets.unsubscribe(caller.client, &process_id);
                    if !sockets.subscribed(&process_id) {
                        conversations::forget(self.peers, &process_id);
                    }
                }
                return Err(error);
            }
        };
        let mut reply = self.view.qualify_integrated_subscribed(reply);
        let current = || self.current(generation);
        // A reply from a link that has since closed says nothing about
        // control on its successor, which subscribes again itself.
        sockets.remote_conversation_control(
            &process_id,
            generation,
            &reply,
            Some(caller.client),
            false,
            current,
        );
        if let Some(obj) = reply.as_object_mut() {
            obj.remove("control_revision");
        }
        let controlling = sockets.controls(caller.client, &process_id);
        if bundled {
            return self.bundle(caller, &request, generation, reply, controlling);
        }
        reply["controlling"] = Value::Bool(controlling);
        Ok(reply)
    }

    /// The other host's qualified window, bundled against this host's
    /// receipts. A window from a link that has since closed, or for a
    /// browser that has moved on, is dropped: the browser reads over HTTP,
    /// and a reconnect subscribes again and asks for a resync.
    fn bundle(
        &self,
        caller: &Caller,
        request: &AgentSubscribe,
        generation: u64,
        mut reply: Value,
        controlling: bool,
    ) -> Result<Value, String> {
        let watching = caller
            .sockets
            .client_subscribed(caller.client, &request.process_id);
        let mut subscribed = AgentSubscribed {
            controlling: controlling && watching,
            sync: None,
            conversation: None,
            snapshot_error: reply["snapshot_error"].as_str().map(str::to_owned),
            wake_error: None,
        };
        let window = reply
            .get_mut("conversation")
            .map(Value::take)
            .and_then(|window| serde_json::from_value::<AgentConversation>(window).ok())
            .filter(|window| window.process_id == request.process_id);
        if let Some(window) = window
            && watching
            && self.current(generation)
        {
            match caller.app.agents.bundle_paired(
                window,
                request.sync.as_deref().unwrap_or_default(),
                subscribed.controlling,
                request.text_deltas == Some(true),
            ) {
                Ok(bundled) => subscribed = bundled,
                // The subscription holds; the browser reads over HTTP.
                Err(error) => tracing::warn!(?error, "a paired window could not be bundled"),
            }
        }
        serde_json::to_value(subscribed).map_err(|error| error.to_string())
    }

    /// Asks for the bounded window on `generation`. A host from before
    /// windows refuses the request; it is asked plainly instead, and the
    /// browser reads over HTTP. One that names the field is asked plainly
    /// for the rest of that link generation. A plain request that fails too
    /// shows its own reason.
    ///
    /// The window comes as a delta against the one this host last rebuilt
    /// for the process, when the other host knows deltas. A host from
    /// before them refuses `window_base`, and is asked for whole windows
    /// for the rest of that link generation.
    async fn window_on(&self, generation: u64, process_id: String) -> Result<Value, String> {
        let (windows_refused, bases_refused) = {
            let inner = self.peers.relay().lock();
            (
                inner.windows_refused.get(self.host_id) == Some(&generation),
                inner.bases_refused.get(self.host_id) == Some(&generation),
            )
        };
        if !windows_refused {
            let base = (!bases_refused)
                .then(|| conversations::window(self.peers, self.host_id, &process_id));
            let mut params =
                json!({ "process_id": process_id, "subscribed": true, "window": true });
            if let Some(base) = &base {
                params["window_base"] = Value::String(
                    base.as_ref()
                        .map(|base| base.token.clone())
                        .unwrap_or_default(),
                );
            }
            let reply = self.request_window(generation, params.clone()).await;
            let reply = match reply {
                Err(PeerError::Remote {
                    status: 400,
                    message,
                }) if base.is_some() && message.contains("unknown field `window_base`") => {
                    {
                        let mut inner = self.peers.relay().lock();
                        if inner.current(self.host_id, generation) {
                            inner
                                .bases_refused
                                .insert(self.host_id.to_owned(), generation);
                        }
                    }
                    if let Some(params) = params.as_object_mut() {
                        params.remove("window_base");
                    }
                    self.request_window(generation, params).await
                }
                reply => reply,
            };
            match reply {
                Err(PeerError::Remote {
                    status: 400,
                    message,
                }) if message.contains("window") => {
                    let mut inner = self.peers.relay().lock();
                    if inner.current(self.host_id, generation) {
                        inner
                            .windows_refused
                            .insert(self.host_id.to_owned(), generation);
                    }
                }
                Ok(reply) => {
                    return Ok(self.rebuild(generation, &process_id, base.flatten(), reply));
                }
                reply => return reply.map_err(|error| socket_message(error, self.name)),
            }
        }
        self.send_conversation_on(generation, process_id, true, None)
            .await
    }

    async fn request_window(&self, generation: u64, params: Value) -> Result<Value, PeerError> {
        self.peers
            .request_via(
                self.host_id,
                generation,
                "client.conversation",
                Some(params),
                RELAY_TIMEOUT,
            )
            .await
    }

    /// Turns a window reply's delta back into the whole raw window, before
    /// any ID is qualified, and keeps it as the next base. A delta that
    /// doesn't rebuild exactly is dropped with its base: the browser reads
    /// over HTTP, and the next read starts whole.
    fn rebuild(
        &self,
        generation: u64,
        raw: &str,
        base: Option<PeerWindow>,
        mut reply: Value,
    ) -> Value {
        let Some(sync) = reply
            .as_object_mut()
            .and_then(|reply| reply.remove("window_sync"))
        else {
            return reply;
        };
        let compact = reply
            .as_object_mut()
            .and_then(|reply| reply.remove("conversation"));
        let rebuilt = serde_json::from_value::<ConversationSync>(sync)
            .map_err(AppError::from)
            .and_then(|sync| {
                let compact = compact.map(serde_json::from_value).transpose()?;
                crate::agents::rebuild_peer_window(base.as_ref(), compact, &sync)
            })
            .and_then(|(window, receipt)| Ok((serde_json::to_value(window.as_ref())?, receipt)));
        match rebuilt {
            Ok((window, receipt)) => {
                conversations::keep_window_on(self.peers, self.host_id, generation, raw, receipt);
                reply["conversation"] = window;
            }
            Err(error) => {
                tracing::warn!(?error, "a paired window delta could not be rebuilt");
                conversations::keep_window_on(self.peers, self.host_id, generation, raw, None);
            }
        }
        reply
    }

    async fn send_conversation_on(
        &self,
        generation: u64,
        process_id: String,
        subscribed: bool,
        snapshot: Option<bool>,
    ) -> Result<Value, String> {
        let mut params = json!({ "process_id": process_id, "subscribed": subscribed });
        if let Some(snapshot) = snapshot {
            params["snapshot"] = Value::Bool(snapshot);
        }
        self.peers
            .request_via(
                self.host_id,
                generation,
                "client.conversation",
                Some(params),
                RELAY_TIMEOUT,
            )
            .await
            .map_err(|error| socket_message(error, self.name))
    }

    /// The other host says whether this host may control its process; this
    /// host chooses which of its browsers does.
    async fn subscribe(&self, caller: &Caller, args: &Value) -> Result<Value, String> {
        let process_id = args["process_id"]
            .as_str()
            .ok_or("process_id is required")?
            .to_owned();
        let sockets = &caller.sockets;
        if args["subscribed"] != Value::Bool(true) {
            sockets.unsubscribe(caller.client, &process_id);
            if !sockets.subscribed(&process_id) {
                terminals::released(self.peers, vec![process_id.clone()]);
            }
            return Ok(
                json!({ "ok": true, "process_id": process_id, "controlling": false, "resized": false }),
            );
        }
        let (_, raw_id) = process_id.split_once(':').ok_or("process_id is required")?;
        let gate = terminals::subscription_gate(self.peers, self.host_id, raw_id);
        let _turn = gate.lock().await;
        let added = sockets
            .subscribe_remote(caller.client, &process_id, || {
                super::name_of(self.peers, self.host_id).is_none_or(|name| name == self.name)
            })
            .map_err(|error| error.to_string())?;
        // While the link is down, the subscription waits for
        // `terminals::reconnected` to take it up.
        let waiting =
            json!({ "ok": true, "process_id": process_id, "controlling": false, "resized": false });
        let Some(generation) = self.peers.generation(self.host_id).filter(|generation| {
            terminals::watch(
                self.peers,
                self.host_id,
                *generation,
                self.name,
                &process_id,
            )
        }) else {
            return Ok(waiting);
        };
        // The other host sizes the terminal as it subscribes, as a local
        // subscribe does, only for the browser that will control it.
        let wants_control = !sockets.controlled(&process_id);
        let mut subscribe = json!({ "process_id": raw_id, "subscribed": true });
        if wants_control {
            for key in ["cols", "rows", "cell_width", "cell_height", "resize_seq"] {
                if !args[key].is_null() {
                    subscribe[key] = args[key].clone();
                }
            }
        }
        let subscribed = self
            .peers
            .request_via(
                self.host_id,
                generation,
                "client.socket",
                Some(json!({ "op": "patterm:terminal:subscribe", "args": subscribe })),
                RELAY_TIMEOUT,
            )
            .await;
        let reply = match subscribed {
            Ok(reply) => reply,
            Err(PeerError::NotConnected | PeerError::Closed) => return Ok(waiting),
            Err(error) => {
                if added {
                    sockets.unsubscribe(caller.client, &process_id);
                    if !sockets.subscribed(&process_id) {
                        terminals::released(self.peers, vec![process_id]);
                    }
                }
                return Err(socket_message(error, self.name));
            }
        };
        // A reply from a link that has since closed grants nothing; the
        // reconnect subscribes again.
        // Granted only if no browser here took control meanwhile, and only
        // on the link that answered.
        let granted = wants_control
            && reply["controlling"] == Value::Bool(true)
            && sockets.grant_remote(caller.client, &process_id, true, || {
                self.current(generation)
            }) == RemoteGrant::Granted;
        let resized = granted && reply["resized"] == Value::Bool(true);
        Ok(json!({
            "ok": true,
            "process_id": process_id,
            "controlling": sockets.controls(caller.client, &process_id),
            "resized": resized,
        }))
    }

    async fn take_control(&self, caller: &Caller, args: &Value) -> Result<Value, String> {
        let process_id = args["process_id"]
            .as_str()
            .ok_or("process_id is required")?
            .to_owned();
        if !caller.sockets.subscribed(&process_id) {
            return Err("Subscribe before taking terminal control".to_owned());
        }
        let (reply, generation) = self
            .send_on(
                "patterm:terminal:take-control",
                json!({ "process_id": process_id }),
            )
            .await?;
        if !self.current(generation) {
            return Err(PeerError::Closed.message(self.name));
        }
        if conversations::is(self.peers, &process_id) && reply["control_revision"].is_u64() {
            caller.sockets.remote_conversation_control(
                &process_id,
                generation,
                &reply,
                Some(caller.client),
                true,
                || self.current(generation),
            );
            caller
                .sockets
                .check_control(caller.client, &process_id, crate::socket::Controlled::Agent)
                .map_err(|error| error.to_string())?;
            return Ok(json!({"ok":true}));
        }
        caller
            .sockets
            .take_remote_control(caller.client, &process_id, || self.current(generation))
            .map_err(|error| error.to_string())?;
        Ok(json!({ "ok": true }))
    }
}

/// A socket relay's failure as the browser reads it: the message only. A
/// fault on the other host shows as one here does.
fn socket_message(error: PeerError, name: &str) -> String {
    match error {
        // A refusal, or the other host's deliberate 503 (busy, not available
        // yet), keeps its message.
        PeerError::Remote { status, message } if status < 500 || status == 503 => message,
        PeerError::Remote { .. } => "Server Error".to_owned(),
        error => error.message(name),
    }
}

fn fault(error: &AppError) -> String {
    tracing::error!(?error, "relayed socket command failed");
    "Server Error".to_owned()
}

/// Where an upload is stored: this host, or a connected paired host.
#[derive(Clone, Debug)]
pub enum UploadTarget {
    Local,
    Peer(UploadPeer),
}

#[derive(Clone, Debug)]
pub struct UploadPeer {
    pub name: String,
    pub host_id: String,
    pub generation: u64,
}

/// Resolves `/api/upload`'s target from `process_id` or `host`. An explicit
/// `host` names a unique paired host when no process exists yet; unknown,
/// ambiguous or offline hosts are refused and never fall back to local.
pub async fn upload_target(
    app: &App,
    process_id: Option<&str>,
    host: Option<&str>,
) -> AppResult<UploadTarget> {
    let process_id = process_id.filter(|id| !id.is_empty());
    let has_host = host.is_some();
    if has_host && process_id.is_some() {
        return Err(AppError::http(
            StatusCode::BAD_REQUEST,
            "Specify either process_id or host, not both.",
        ));
    }
    if let Some(host) = host {
        let name = host.trim();
        let names = names(app).await?;
        return peer_named(app, &names, name).await;
    }
    if let Some((host, _)) = process_id.and_then(|id| id.split_once(':')) {
        let names = names(app).await?;
        return peer_named(app, &names, host).await;
    }
    Ok(UploadTarget::Local)
}

async fn peer_named(app: &App, names: &Names, host: &str) -> AppResult<UploadTarget> {
    if host.is_empty() {
        return Err(AppError::http(
            StatusCode::BAD_REQUEST,
            "host must not be empty.",
        ));
    }
    let local = host == names.me;
    let mut matched = names.peers.iter().filter(|(name, _, _)| name == host);
    let first = matched.next();
    let ambiguous = matched.next().is_some() || (local && first.is_some());
    if ambiguous {
        return Err(AppError::http(
            StatusCode::BAD_REQUEST,
            format!("More than one host is called {host}."),
        ));
    }
    if local {
        return Ok(UploadTarget::Local);
    }
    let Some((name, host_id, _)) = first else {
        return Err(AppError::http(
            StatusCode::BAD_REQUEST,
            format!("No paired host is called {host}."),
        ));
    };
    let Some(generation) = app.peers.generation(host_id) else {
        return Err(PeerError::NotConnected.for_owner(name));
    };
    Ok(UploadTarget::Peer(UploadPeer {
        name: name.clone(),
        host_id: host_id.clone(),
        generation,
    }))
}

/// Streams an upload to `peer`, saving it on that host.
pub async fn upload_stream(
    app: &App,
    peer: &UploadPeer,
    name: &str,
    declared_size: Option<u64>,
    body: Body,
) -> AppResult<String> {
    let deadline = Instant::now() + UPLOAD_TOTAL_TIMEOUT;
    let _slot = app
        .uploads
        .outbound_slot(deadline)
        .await
        .map_err(UploadError::into_app_error)?;
    let mut params = json!({ "name": name });
    if let Some(size) = declared_size {
        params["size"] = json!(size);
    }
    let begin = app
        .peers
        .request_via(
            &peer.host_id,
            peer.generation,
            "client.upload.begin",
            Some(params),
            UPLOAD_COMMIT_TIMEOUT,
        )
        .await;
    let id = match begin {
        Ok(Value::String(id)) => id,
        Ok(_) => return Err(bad_gateway(peer)),
        Err(error) if peer_lacks_upload_method(&error) => {
            return upload_legacy_stream(app, peer, name, declared_size, body, deadline).await;
        }
        Err(error) => return Err(error.for_owner(&peer.name)),
    };
    let mut guard = RemoteUploadGuard {
        peers: app.peers.clone(),
        host_id: peer.host_id.clone(),
        generation: peer.generation,
        id: id.clone(),
        armed: true,
    };
    if let Err(error) = forward_upload_body(app, peer, &id, body, deadline).await {
        abort_remote(app, peer, &id).await;
        guard.armed = false;
        return Err(error);
    }
    match app
        .peers
        .request_via(
            &peer.host_id,
            peer.generation,
            "client.upload.finish",
            Some(json!({ "id": id })),
            UPLOAD_COMMIT_TIMEOUT,
        )
        .await
    {
        Ok(Value::String(path)) => {
            guard.armed = false;
            Ok(path)
        }
        Ok(_) => {
            abort_remote(app, peer, &id).await;
            guard.armed = false;
            Err(bad_gateway(peer))
        }
        Err(error) => {
            abort_remote(app, peer, &id).await;
            guard.armed = false;
            Err(error.for_owner(&peer.name))
        }
    }
}

fn peer_lacks_upload_method(error: &PeerError) -> bool {
    matches!(
        error,
        PeerError::Remote { status, message }
            if matches!(*status, 403..=405) && message.contains("Unknown peer method")
    )
}

async fn send_relay_chunk(app: &App, peer: &UploadPeer, id: &str, bytes: &[u8]) -> AppResult<()> {
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    app.peers
        .request_via(
            &peer.host_id,
            peer.generation,
            "client.upload.chunk",
            Some(json!({ "id": id, "data": data })),
            UPLOAD_TIMEOUT,
        )
        .await
        .map(|_| ())
        .map_err(|error| error.for_owner(&peer.name))
}

/// One round trip per full block rather than per incoming HTTP frame.
/// Flush a partial block after a second, even if the next frame is delayed.
async fn forward_upload_body(
    app: &App,
    peer: &UploadPeer,
    id: &str,
    body: Body,
    total_deadline: Instant,
) -> AppResult<()> {
    let mut stream = body.into_data_stream();
    let mut pending = Vec::with_capacity(RELAY_CHUNK_BYTES);
    let mut idle_deadline = Instant::now() + UPLOAD_IDLE_TIMEOUT;
    let mut flush_at = total_deadline;
    loop {
        let deadline = idle_deadline.min(total_deadline);
        let now = Instant::now();
        if now >= deadline {
            return Err(timeout_error());
        }
        if now >= flush_at {
            send_relay_chunk(app, peer, id, &pending).await?;
            pending.clear();
            flush_at = total_deadline;
            continue;
        }
        let mut frame = match tokio::time::timeout_at(deadline.min(flush_at), stream.next()).await {
            Err(_) => continue, // Check which deadline expired above.
            Ok(None) => break,
            Ok(Some(Err(_))) => {
                return Err(AppError::http(
                    StatusCode::BAD_REQUEST,
                    "The upload was interrupted.",
                ));
            }
            Ok(Some(Ok(frame))) => frame,
        };
        while !frame.is_empty() {
            if pending.is_empty() {
                flush_at = Instant::now() + RELAY_FLUSH_INTERVAL;
            }
            let take = (RELAY_CHUNK_BYTES - pending.len()).min(frame.len());
            pending.extend_from_slice(&frame.split_to(take));
            if pending.len() == RELAY_CHUNK_BYTES {
                send_relay_chunk(app, peer, id, &pending).await?;
                pending.clear();
                flush_at = total_deadline;
            }
        }
        idle_deadline = Instant::now() + UPLOAD_IDLE_TIMEOUT;
    }
    if !pending.is_empty() {
        send_relay_chunk(app, peer, id, &pending).await?;
    }
    Ok(())
}

/// A paired host from before streamed uploads takes only a small legacy
/// base64 call. Keep that working without buffering a large file: anything
/// over its 10 MiB limit is refused instead of stored here.
async fn upload_legacy_stream(
    app: &App,
    peer: &UploadPeer,
    name: &str,
    declared_size: Option<u64>,
    body: Body,
    deadline: Instant,
) -> AppResult<String> {
    if declared_size.is_some_and(|size| size > crate::uploads::MAX_LEGACY_UPLOAD_BYTES as u64) {
        return Err(AppError::http(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "Files sent to an agent on {} must be at most 10 MiB until {} is updated",
                peer.name, peer.name
            ),
        ));
    }
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(timeout_error());
        }
        let wait = UPLOAD_IDLE_TIMEOUT.min(deadline - now);
        let next = match tokio::time::timeout(wait, stream.next()).await {
            Err(_) => return Err(timeout_error()),
            Ok(None) => break,
            Ok(Some(Ok(chunk))) => chunk,
            Ok(Some(Err(_))) => {
                return Err(AppError::http(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Request body is too large",
                ));
            }
        };
        if let Some(declared) = declared_size
            && bytes.len() as u64 + next.len() as u64 > declared
        {
            return Err(UploadError::SizeMismatch.into_app_error());
        }
        if bytes.len() + next.len() > crate::uploads::MAX_LEGACY_UPLOAD_BYTES {
            return Err(AppError::http(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "Files sent to an agent on {} must be at most 10 MiB until {} is updated",
                    peer.name, peer.name
                ),
            ));
        }
        bytes.extend_from_slice(&next);
    }
    if let Some(declared) = declared_size
        && bytes.len() as u64 != declared
    {
        return Err(UploadError::SizeMismatch.into_app_error());
    }
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let reply = app
        .peers
        .request_via(
            &peer.host_id,
            peer.generation,
            "client.upload",
            Some(json!({ "name": name, "data": data })),
            UPLOAD_TIMEOUT,
        )
        .await
        .map_err(|error| error.for_owner(&peer.name))?;
    match reply {
        Value::String(path) => Ok(path),
        _ => Err(bad_gateway(peer)),
    }
}

fn bad_gateway(peer: &UploadPeer) -> AppError {
    AppError::http(
        StatusCode::BAD_GATEWAY,
        format!("The request failed on {}.", peer.name),
    )
}

fn timeout_error() -> AppError {
    AppError::http(StatusCode::REQUEST_TIMEOUT, "The upload timed out.")
}

async fn abort_remote(app: &App, peer: &UploadPeer, id: &str) {
    let _ = app
        .peers
        .request_via(
            &peer.host_id,
            peer.generation,
            "client.upload.abort",
            Some(json!({ "id": id })),
            UPLOAD_ABORT_TIMEOUT,
        )
        .await;
}

/// Aborts the remote session if this request is cancelled mid-upload.
struct RemoteUploadGuard {
    peers: Peers,
    host_id: String,
    generation: u64,
    id: String,
    armed: bool,
}

impl Drop for RemoteUploadGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let peers = self.peers.clone();
        let host_id = std::mem::take(&mut self.host_id);
        let generation = self.generation;
        let id = std::mem::take(&mut self.id);
        handle.spawn(async move {
            let _ = peers
                .request_via(
                    &host_id,
                    generation,
                    "client.upload.abort",
                    Some(json!({ "id": id })),
                    UPLOAD_ABORT_TIMEOUT,
                )
                .await;
        });
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod tests {
    use super::*;

    #[test]
    fn only_launch_and_resume_wait_for_harness_recovery() {
        for path in ["/api/agents", "/api/history/resume"] {
            assert_eq!(client_timeout("POST", path).as_secs(), 300);
            assert_eq!(client_timeout("GET", path), RELAY_TIMEOUT);
        }
        assert_eq!(client_timeout("POST", "/api/commands/run"), RELAY_TIMEOUT);
    }

    #[test]
    fn integrated_routes_preserve_native_parent_ids_and_other_routes_keep_workbench_ancestry() {
        let view = View {
            peer: "workstation".to_owned(),
            me: "laptop".to_owned(),
            links: vec![("project_local".to_owned(), "project_remote".to_owned())],
        };
        let hash = "a".repeat(64);
        let conversation = client_reply(
            &view,
            "/api/agents/{process}/conversation",
            json!({
                "processId": "process_7",
                "snapshot": {
                    "messages": [{
                        "id": "process_7",
                        "parentId": "session_1",
                        "role": "assistant",
                        "kind": "text",
                        "text": "child",
                        "attachments": [{ "type": "image", "sha256": hash.clone() }]
                    }]
                }
            }),
        );
        assert_eq!(conversation["processId"], "workstation:process_7");
        assert_eq!(conversation["snapshot"]["messages"][0]["id"], "process_7");
        assert_eq!(
            conversation["snapshot"]["messages"][0]["parentId"],
            "session_1"
        );
        assert_eq!(
            conversation["snapshot"]["messages"][0]["attachments"][0]["sha256"],
            format!("workstation:{hash}")
        );

        let older = client_reply(
            &view,
            "/api/agents/{process}/older",
            json!({
                "messages": [{
                    "id": "process_7",
                    "parentId": "session_1",
                    "role": "assistant",
                    "kind": "text",
                    "text": "older"
                }]
            }),
        );
        assert_eq!(older["messages"][0]["id"], "process_7");
        assert_eq!(older["messages"][0]["parentId"], "session_1");

        let output = client_reply(
            &view,
            "/api/agents/{process}/tasks/{task}/output",
            json!({
                "format": "messages",
                "version": "v1",
                "cursor": "task_cursor:process_7",
                "messages": [{
                    "id": "process_7",
                    "parentId": "session_1",
                    "role": "assistant",
                    "kind": "text",
                    "text": "task"
                }]
            }),
        );
        assert_eq!(output["version"], "v1");
        assert_eq!(output["cursor"], "task_cursor:process_7");
        assert_eq!(output["messages"][0]["id"], "process_7");
        assert_eq!(output["messages"][0]["parentId"], "session_1");

        let workbench = client_reply(
            &view,
            "/api/workbench/record",
            json!({
                "projectSessions": [{
                    "id": "session_1",
                    "parentId": "session_2",
                    "processId": "process_7"
                }]
            }),
        );
        assert_eq!(
            workbench["projectSessions"][0]["parentId"],
            "workstation:session_2"
        );
        assert_eq!(
            workbench["projectSessions"][0]["processId"],
            "workstation:process_7"
        );
    }

    #[test]
    fn html_figure_data_is_opaque_to_record_qualification() {
        let view = View {
            peer: "peer".into(),
            me: "here".into(),
            links: vec![("project_local".into(), "project_remote".into())],
        };
        let page = json!({"sha256": "a".repeat(64), "data": {
            "project_id": "project_remote", "session_id": "session_1"
        }});
        for path in [
            "/api/figures/{sha256}",
            "/api/figures/{sha256}/document",
            "/api/figure-templates/example",
        ] {
            assert_eq!(client_reply(&view, path, page.clone()), page);
        }
        let ordinary = client_reply(&view, "/api/projects", page);
        assert_eq!(ordinary["data"]["project_id"], "project_local");
        assert_eq!(ordinary["data"]["session_id"], "peer:session_1");
    }

    #[test]
    fn history_replies_use_typed_transforms_without_rewriting_provider_fields() {
        let view = View {
            peer: "workstation".to_owned(),
            me: "laptop".to_owned(),
            links: vec![("project_local".to_owned(), "project_remote".to_owned())],
        };
        let hash = "a".repeat(64);
        let metadata = json!({
            "parentId": "native_parent",
            "session_id": "metadata_session",
            "project_id": "metadata_project",
            "sha256": hash.clone()
        });
        let list = client_reply(
            &view,
            "/api/projects/{project}/history",
            json!({
                "conversations": [{
                    "id": "conversation_1",
                    "providerConversationId": "ses_provider:1",
                    "projectId": "project_remote",
                    "sessionId": "session_2",
                    "metadata": metadata.clone()
                }]
            }),
        );
        assert_eq!(list["conversations"][0]["id"], "workstation:conversation_1");
        assert_eq!(list["conversations"][0]["projectId"], "project_local");
        assert_eq!(
            list["conversations"][0]["sessionId"],
            "workstation:session_2"
        );
        assert_eq!(
            list["conversations"][0]["providerConversationId"],
            "ses_provider:1"
        );
        assert_eq!(list["conversations"][0]["metadata"], metadata);

        let search = client_reply(
            &view,
            "/api/projects/{project}/history/search",
            json!({
                "conversations": [{
                    "id": "conversation_1",
                    "projectId": "project_remote",
                    "root": { "id": "conversation_0", "title": "Root" },
                    "match": { "messageId": "native:message", "preview": "hit" },
                    "metadata": metadata.clone()
                }],
                "semantic": false
            }),
        );
        assert_eq!(
            search["conversations"][0]["id"],
            "workstation:conversation_1"
        );
        assert_eq!(
            search["conversations"][0]["root"]["id"],
            "workstation:conversation_0"
        );
        assert_eq!(
            search["conversations"][0]["match"],
            json!({ "messageId": "native:message", "preview": "hit" })
        );
        assert_eq!(search["conversations"][0]["metadata"], metadata);

        let page = client_reply(
            &view,
            "/api/history/conversations/{conversation}",
            json!({
                "conversation": {
                    "id": "conversation_1",
                    "projectId": "project_remote",
                    "metadata": metadata.clone()
                },
                "messages": [{
                    "id": "message_1",
                    "conversationId": "conversation_1",
                    "providerMessageId": "native:message",
                    "parentProviderMessageId": "native:parent",
                    "turnId": "native:turn",
                    "metadata": metadata.clone(),
                    "media": [{ "sha256": hash.clone() }]
                }]
            }),
        );
        assert_eq!(page["conversation"]["id"], "workstation:conversation_1");
        assert_eq!(page["messages"][0]["id"], "message_1");
        assert_eq!(
            page["messages"][0]["conversationId"],
            "workstation:conversation_1"
        );
        assert_eq!(page["messages"][0]["providerMessageId"], "native:message");
        assert_eq!(
            page["messages"][0]["parentProviderMessageId"],
            "native:parent"
        );
        assert_eq!(page["messages"][0]["turnId"], "native:turn");
        assert_eq!(page["messages"][0]["metadata"], metadata);
        assert_eq!(
            page["messages"][0]["media"][0]["sha256"],
            format!("workstation:{hash}")
        );

        let families = client_reply(
            &view,
            "/api/projects/{project}/history/families",
            json!({
                "conversations": [{
                    "id": "conversation_1",
                    "parentConversationId": null,
                    "metadata": metadata.clone()
                }],
                "descendants": [{
                    "id": "conversation_2",
                    "parentConversationId": "conversation_1",
                    "metadata": metadata.clone()
                }],
                "total": 1,
                "hasMore": false
            }),
        );
        assert_eq!(
            families["descendants"][0]["parentConversationId"],
            "workstation:conversation_1"
        );
        assert_eq!(families["descendants"][0]["metadata"], metadata);

        let media = client_reply(
            &view,
            "/api/projects/{project}/media",
            json!({ "items": [{
                "sha256": hash.clone(),
                "conversationId": "conversation_1",
                "sessionId": "session_2",
                "messageId": "message_3"
            }], "total": 1 }),
        );
        assert_eq!(media["items"][0]["sha256"], format!("workstation:{hash}"));
        assert_eq!(
            media["items"][0]["conversationId"],
            "workstation:conversation_1"
        );
        assert_eq!(media["items"][0]["sessionId"], "workstation:session_2");
        assert_eq!(media["items"][0]["messageId"], "message_3");

        let data = json!({ "mime": "image/png", "data": "aGVsbG8=" });
        assert_eq!(
            client_reply(
                &view,
                "/api/projects/{project}/media/{sha256}",
                data.clone()
            ),
            data
        );

        let resumed = client_reply(
            &view,
            "/api/history/resume",
            json!({
                "session_id": "session_new",
                "process_id": "process_new",
                "harness": "codex",
                "name": "Resumed",
                "replaced_process_id": "process_old"
            }),
        );
        assert_eq!(resumed["session_id"], "workstation:session_new");
        assert_eq!(resumed["process_id"], "workstation:process_new");
        assert_eq!(resumed["replaced_process_id"], "workstation:process_old");

        let workspace = client_reply(
            &view,
            "/api/search",
            json!({
                "query": "needle",
                "results": [{
                    "kind": "conversation_message",
                    "owner_id": "native:message_1",
                    "project_id": "project_remote",
                    "target": {
                        "project_id": "project_remote",
                        "tab": "history",
                        "terminal_process_id": null,
                        "conversation_id": "conversation_1",
                        "conversation_message_id": "native:message_1"
                    }
                }],
                "groups": {
                    "session": [{
                        "kind": "session",
                        "owner_id": "session_1",
                        "project_id": "project_remote",
                        "target": {
                            "project_id": "project_remote",
                            "tab": "agents",
                            "terminal_process_id": "process_7"
                        }
                    }]
                }
            }),
        );
        assert_eq!(workspace["results"][0]["owner_id"], "native:message_1");
        assert_eq!(workspace["results"][0]["project_id"], "project_local");
        assert_eq!(
            workspace["results"][0]["target"]["conversation_id"],
            "workstation:conversation_1"
        );
        assert_eq!(
            workspace["results"][0]["target"]["conversation_message_id"],
            "native:message_1"
        );
        assert_eq!(
            workspace["groups"]["session"][0]["owner_id"],
            "workstation:session_1"
        );
        assert_eq!(
            workspace["groups"]["session"][0]["target"]["terminal_process_id"],
            "workstation:process_7"
        );
    }

    #[test]
    fn stale_qualified_history_owners_are_refused_without_rejecting_opaque_colons() {
        let names = Names {
            me: "laptop".to_owned(),
            peers: vec![("workstation".to_owned(), "host_a".to_owned(), true)],
        };
        let query = json!({});
        let empty = query.as_object().unwrap();
        let project = |value: &str| vec![("project", value.to_owned())];
        let conversation = |value: &str| vec![("conversation", value.to_owned())];
        for allowed in [
            "project_local",
            "workstation:project_remote",
            "laptop:project_remote",
        ] {
            reject_unknown_history_owners(
                &names,
                "/api/projects/{project}/history",
                &project(allowed),
                empty,
                None,
            )
            .unwrap_or_else(|error| panic!("{allowed} should be allowed: {error}"));
        }
        let error = reject_unknown_history_owners(
            &names,
            "/api/projects/{project}/history",
            &project("gone:project_a"),
            empty,
            None,
        )
        .expect_err("a stale project owner is refused");
        assert!(
            error.to_string().contains("No paired host is called gone."),
            "{error}"
        );
        let error = reject_unknown_history_owners(
            &names,
            "/api/history/conversations/{conversation}",
            &conversation("gone:conversation_1"),
            empty,
            None,
        )
        .expect_err("a stale conversation owner is refused");
        assert!(
            error.to_string().contains("No paired host is called gone."),
            "{error}"
        );

        // Opaque search text and message anchors may contain colons.
        let search_query = json!({ "query": "gone:needle" });
        reject_unknown_history_owners(
            &names,
            "/api/projects/{project}/history/search",
            &project("project_local"),
            search_query.as_object().unwrap(),
            None,
        )
        .expect("search query text is not an owner");
        let anchor = json!({ "anchor_message_id": "gone:message_1" });
        reject_unknown_history_owners(
            &names,
            "/api/history/conversations/{conversation}",
            &conversation("conversation_1"),
            anchor.as_object().unwrap(),
            None,
        )
        .expect("an opaque anchor is not an owner");

        let resume = json!({
            "conversation_id": "gone:conversation_1",
            "project_id": "project_local"
        });
        let error =
            reject_unknown_history_owners(&names, "/api/history/resume", &[], empty, Some(&resume))
                .expect_err("a stale resume owner is refused");
        assert!(
            error.to_string().contains("No paired host is called gone."),
            "{error}"
        );
        let resume = json!({
            "conversation_id": "workstation:conversation_1",
            "project_id": "project_local"
        });
        reject_unknown_history_owners(&names, "/api/history/resume", &[], empty, Some(&resume))
            .expect("a known peer owner is allowed");
        let media_query = json!({ "session_id": "gone:session_1" });
        let error = reject_unknown_history_owners(
            &names,
            "/api/projects/{project}/media",
            &project("project_local"),
            media_query.as_object().unwrap(),
            None,
        )
        .expect_err("a stale media session owner is refused");
        assert!(
            error.to_string().contains("No paired host is called gone."),
            "{error}"
        );
        let workspace_query = json!({ "project_id": "gone:project_a" });
        let error = reject_unknown_history_owners(
            &names,
            "/api/search",
            &[],
            workspace_query.as_object().unwrap(),
            None,
        )
        .expect_err("a stale workspace project owner is refused");
        assert!(
            error.to_string().contains("No paired host is called gone."),
            "{error}"
        );
    }

    #[test]
    fn ids_on_two_hosts_are_refused() {
        let names = Names {
            me: "laptop".to_owned(),
            peers: vec![
                ("workstation".to_owned(), "host_a".to_owned(), true),
                ("server".to_owned(), "host_b".to_owned(), true),
            ],
        };
        let found = ["workstation".to_owned(), "server".to_owned()];
        assert!(target(&names, &found, None).is_err());
    }

    #[test]
    fn a_paired_bot_path_names_its_host() {
        assert!(is_record_segment("bot"));
        assert!(!is_record_segment("bots"));
    }

    #[test]
    fn mcp_app_routes_keep_snapshot_sha_and_bridge_payloads_opaque() {
        let view = View {
            peer: "workstation".to_owned(),
            me: "laptop".to_owned(),
            links: Vec::new(),
        };
        let sha = "a".repeat(64);
        let snapshot = json!({
            "sha256": sha,
            "serverId": "mcpsrv_1",
            "toolResult": { "structuredContent": { "sha256": sha, "project_id": "proj_1" } }
        });
        assert_eq!(
            client_reply(&view, "/api/mcp-apps/{sha256}", snapshot.clone()),
            snapshot
        );
        let call_reply = json!({
            "status": "ok",
            "result": { "structuredContent": { "id": "item_1", "sha256": sha } }
        });
        assert_eq!(
            client_reply(
                &view,
                "/api/mcp-apps/{sha256}/tools/call",
                call_reply.clone()
            ),
            call_reply
        );
        let read_reply = json!({
            "contents": [{ "uri": "ui://charts/data", "text": "ok" }]
        });
        assert_eq!(
            client_reply(
                &view,
                "/api/mcp-apps/{sha256}/resources/read",
                read_reply.clone()
            ),
            read_reply
        );
        assert!(is_mcp_app_route("/api/mcp-apps/{sha256}"));
        assert!(is_mcp_app_route("/api/mcp-apps/{sha256}/tools/call"));
        assert!(is_mcp_app_route("/api/mcp-apps/{sha256}/resources/read"));
        assert!(!is_mcp_app_route("/api/agents/{process}/conversation"));
    }

    #[test]
    fn only_an_unknown_peer_method_falls_back_to_legacy_upload() {
        assert!(peer_lacks_upload_method(&PeerError::Remote {
            status: 403,
            message: "Unknown peer method: client.upload.begin".to_owned(),
        }));
        assert!(peer_lacks_upload_method(&PeerError::Remote {
            status: 404,
            message: "Unknown peer method: client.upload.begin".to_owned(),
        }));
        assert!(!peer_lacks_upload_method(&PeerError::Remote {
            status: 403,
            message: "That request cannot reach another host.".to_owned(),
        }));
        assert!(!peer_lacks_upload_method(&PeerError::NotConnected));
    }
}
