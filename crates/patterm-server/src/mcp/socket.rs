//! The local socket agents' `patterm-mcp` helpers connect to.
//!
//! Each line is one JSON request, `{version: 2, id, ...}`, answered by one
//! line with the same `id` and a `result` or an `error`:
//!
//! - `{op: "catalog", identity?}` lists the tools the caller may use. Without
//!   an identity (OpenCode's shared helper) it lists those on for no caller.
//! - `{op: "catalog-subscribe"}` adds `{event: "catalog_changed"}` lines
//!   when the catalogue changes.
//! - `{tool, args, identity}` calls a tool as that agent.
//! - `{op: "cancel", cancelId}` drops the call with that `id`.
//!
//! Requests run concurrently; a connection that closes drops its calls.

use std::collections::HashMap;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::AbortHandle;

use super::{Call, Caller};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::util::lock;

/// The longest request line: a large `execute` program or scratchpad body
/// fits well within it. A longer line closes the connection.
const MAX_LINE: usize = 4 * 1024 * 1024;
/// Replies waiting for a slow reader before its calls wait too.
const REPLY_QUEUE: usize = 64;
/// Calls one connection may run at once; past this, it's refused.
const MAX_CALLS: usize = 64;
const VERSION: u64 = 2;
/// Ops for external MCP servers' credentials and processes, which arrive
/// with the MCP server settings.
const MCP_SERVER_OPS: [&str; 4] = [
    "mcp-headers",
    "mcp-proxy-headers",
    "mcp-endpoint",
    "mcp-exec",
];

/// The listening socket. Dropping it doesn't stop it; call [`stop`].
///
/// [`stop`]: McpSocket::stop
#[derive(Clone)]
pub struct McpSocket {
    path: PathBuf,
    stop: watch::Sender<bool>,
    catalog: broadcast::Sender<()>,
}

impl McpSocket {
    /// Listens on `path`, replacing a socket left by an earlier run (the
    /// runtime lock means none is live), readable only by this user.
    pub fn start(path: &Path, app: App) -> std::io::Result<Self> {
        remove_stale(path)?;
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let (stop, stopped) = watch::channel(false);
        let (catalog, _) = broadcast::channel(4);
        let socket = Self {
            path: path.to_owned(),
            stop,
            catalog: catalog.clone(),
        };
        tokio::spawn(accept(listener, app, catalog, stopped));
        Ok(socket)
    }

    /// Tells subscribed helpers to list their tools again.
    pub fn catalog_changed(&self) {
        // No subscribers is fine.
        let _ = self.catalog.send(());
    }

    /// Stops listening, closes every connection, dropping its calls, and
    /// removes the socket file.
    pub fn stop(&self) {
        self.stop.send_replace(true);
        if let Err(error) = remove_stale(&self.path) {
            tracing::warn!(%error, "the MCP socket could not be removed");
        }
    }
}

/// Waits for [`McpSocket::stop`]. A dropped sender also means stop.
async fn stopping(stopped: &mut watch::Receiver<bool>) {
    let _ = stopped.wait_for(|stop| *stop).await;
}

fn remove_stale(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => std::fs::remove_file(path),
        Ok(_) => Err(std::io::Error::other(format!(
            "{} exists and is not a socket",
            path.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

async fn accept(
    listener: UnixListener,
    app: App,
    catalog: broadcast::Sender<()>,
    mut stopped: watch::Receiver<bool>,
) {
    loop {
        let stream = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(error) => {
                    // Such as running out of file descriptors; don't spin.
                    tracing::warn!(%error, "accepting an MCP connection failed");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
            },
            () = stopping(&mut stopped) => return,
        };
        tokio::spawn(serve(
            stream,
            app.clone(),
            catalog.subscribe(),
            stopped.clone(),
        ));
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    #[serde(default)]
    id: Value,
    #[serde(default)]
    version: Option<u64>,
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    tool: Option<String>,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    identity: Option<String>,
    #[serde(default)]
    cancel_id: Value,
    #[serde(default)]
    opencode_bridge: Option<Value>,
    #[serde(default)]
    opencode_session_id: Option<Value>,
    /// An external MCP server, for the helper ops.
    #[serde(default)]
    server: Option<String>,
    /// A bearer the server just refused.
    #[serde(default)]
    rejected: Option<String>,
}

impl Request {
    fn identity(&self) -> Option<&str> {
        self.identity
            .as_deref()
            .filter(|identity| !identity.is_empty())
    }
}

/// A running call. Whichever of the call and a cancel claims `settled`
/// first answers the request, so each gets exactly one reply.
struct Running {
    task: AbortHandle,
    settled: Arc<AtomicBool>,
}

impl Running {
    fn settle(settled: &AtomicBool) -> bool {
        !settled.swap(true, Ordering::AcqRel)
    }
}

/// Calls running on one connection, by request `id`.
type Calls = Arc<Mutex<HashMap<String, Running>>>;

async fn serve(
    stream: UnixStream,
    app: App,
    mut catalog: broadcast::Receiver<()>,
    mut stopped: watch::Receiver<bool>,
) {
    let (read, mut write) = stream.into_split();
    let (replies, mut queued) = mpsc::channel::<String>(REPLY_QUEUE);
    let writer = tokio::spawn(async move {
        while let Some(reply) = queued.recv().await {
            let mut line = reply;
            line.push('\n');
            if write.write_all(line.as_bytes()).await.is_err() {
                return;
            }
        }
    });
    let calls: Calls = Arc::default();
    let mut subscribed = false;
    let mut lines = BufReader::new(read);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = tokio::select! {
            read = read_line(&mut lines, &mut line) => read,
            changed = catalog.recv(), if subscribed => {
                if !matches!(changed, Err(broadcast::error::RecvError::Closed)) {
                    let _ = replies.send(json!({ "event": "catalog_changed" }).to_string()).await;
                }
                continue;
            }
            () = stopping(&mut stopped) => break,
        };
        match read {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => {
                tracing::debug!(%error, "an MCP connection closed");
                break;
            }
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let request: Request = match serde_json::from_slice(&line) {
            Ok(request) => request,
            Err(error) => {
                let reply =
                    json!({ "id": Value::Null, "error": format!("invalid MCP request: {error}") })
                        .to_string();
                let _ = replies.send(reply).await;
                continue;
            }
        };
        let id = request.id.clone();
        if request.version != Some(VERSION) {
            let _ = replies
                .send(failed(&id, "unsupported MCP shim version"))
                .await;
            continue;
        }
        match request.op.as_deref() {
            Some("cancel") => {
                // The shim waits for the cancelled call's reply to free its
                // worker, then drops it, as TypeScript's aborted call replied.
                if let Some(call) =
                    key(&request.cancel_id).and_then(|key| lock(&calls).remove(&key))
                {
                    // A call that already claimed its reply may be waiting
                    // to send it; leave that one to finish.
                    if Running::settle(&call.settled) {
                        call.task.abort();
                        let _ = replies
                            .send(failed(&request.cancel_id, "MCP request cancelled"))
                            .await;
                    }
                }
            }
            Some("catalog") => {
                let replies = replies.clone();
                let app = app.clone();
                tokio::spawn(async move {
                    let listed = match request.opencode_bridge.as_ref() {
                        Some(token) => bridge_catalogue(&app, token),
                        None => catalogue(&app, request.identity()).await,
                    };
                    let reply = match listed {
                        Ok(result) => {
                            json!({ "id": id, "result": result, "push": true }).to_string()
                        }
                        Err(error) => failed(&id, &shown(error)),
                    };
                    let _ = replies.send(reply).await;
                });
            }
            Some("catalog-subscribe") => {
                if request.opencode_bridge.is_some()
                    && !super::opencode::is_bridge(&app.config, request.opencode_bridge.as_ref())
                {
                    let _ = replies
                        .send(failed(&id, "Invalid OpenCode bridge identity"))
                        .await;
                    continue;
                }
                subscribed = true;
                let _ = replies
                    .send(json!({ "id": id, "result": { "subscribed": true } }).to_string())
                    .await;
            }
            Some(op) if MCP_SERVER_OPS.contains(&op) => {
                let replies = replies.clone();
                let app = app.clone();
                let op = op.to_owned();
                tokio::spawn(async move {
                    let reply = match helper_op(&app, &op, &request).await {
                        Ok(result) => json!({ "id": id, "result": result }).to_string(),
                        // Tells the bridge a server that was turned off from
                        // Patterm being unable to answer.
                        Err(error) => {
                            let refused = error.status_code().is_client_error();
                            json!({ "id": id, "error": shown(error), "refused": refused })
                                .to_string()
                        }
                    };
                    let _ = replies.send(reply).await;
                });
            }
            Some(op) => {
                let _ = replies
                    .send(failed(&id, &format!("unknown MCP op {op}")))
                    .await;
            }
            None => start_call(request, &app, &calls, &replies),
        }
    }
    // Closing drops the connection's calls.
    for (_, call) in lock(&calls).drain() {
        call.task.abort();
    }
    drop(replies);
    let _ = writer.await;
}

/// Starts a tool call, replying when it ends unless a cancel answered first.
fn start_call(request: Request, app: &App, calls: &Calls, replies: &mpsc::Sender<String>) {
    let id = request.id.clone();
    let refuse = |message: &str| {
        let reply = failed(&id, message);
        let replies = replies.clone();
        tokio::spawn(async move { replies.send(reply).await });
    };
    let Some(tool) = request.tool.clone() else {
        return refuse("request is missing a \"tool\" name");
    };
    // OpenCode's shared bridge names the session; its agent is looked up.
    let bridged = request.opencode_bridge.is_some() || request.opencode_session_id.is_some();
    let identity = request.identity().map(str::to_owned);
    if !bridged && identity.is_none() {
        return refuse("MCP call has no Patterm agent identity. Start the agent from Patterm.");
    }
    let bridge = (
        request.opencode_bridge.clone(),
        request.opencode_session_id.clone(),
    );
    let key = key(&id);
    let mut running = lock(calls);
    if running.len() >= MAX_CALLS {
        drop(running);
        return refuse("too many MCP calls are running on this connection");
    }
    let app = app.clone();
    let replies = replies.clone();
    let finished = Arc::clone(calls);
    let finished_key = key.clone();
    let settled = Arc::new(AtomicBool::new(false));
    let mine = Arc::clone(&settled);
    let task = tokio::spawn(async move {
        let result = async {
            let identity = match identity.filter(|_| !bridged) {
                Some(identity) => identity,
                None => {
                    super::opencode::identity(&app, bridge.0.as_ref(), bridge.1.as_ref()).await?
                }
            };
            let caller = Arc::new(Caller::resolve(&app.db, &identity).await?);
            let tools = app.mcp_tools.clone();
            let call = Call {
                app: app.clone(),
                caller,
                tools: tools.clone(),
            };
            tools.call_public(&tool, request.args, call).await
        }
        .await;
        if let Some(key) = finished_key {
            let mut running = lock(&finished);
            // A reused id may have replaced this call's entry.
            if running
                .get(&key)
                .is_some_and(|call| Arc::ptr_eq(&call.settled, &mine))
            {
                running.remove(&key);
            }
        }
        if !Running::settle(&mine) {
            return;
        }
        let reply = match result {
            Ok(result) => answered(&id, &result),
            Err(error) => failed(&id, &shown(error)),
        };
        let _ = replies.send(reply).await;
    });
    if let Some(key) = key {
        // A reused id replaces the earlier call's handle; that call still
        // runs and replies.
        running.insert(
            key,
            Running {
                task: task.abort_handle(),
                settled,
            },
        );
    }
}

async fn catalogue(app: &App, identity: Option<&str>) -> AppResult<Value> {
    // An identity that no longer resolves lists the tools on for no caller.
    let caller = match identity {
        Some(identity) => Caller::resolve(&app.db, identity).await.ok(),
        None => None,
    };
    let listed: Vec<_> = app
        .mcp_tools
        .listed(caller.as_ref())
        .map(|tool| tool.descriptor(caller.as_ref()))
        .collect();
    Ok(serde_json::to_value(listed)?)
}

/// The tools OpenCode's shared bridge lists: every tool a local OpenCode
/// agent may call, whatever its role.
fn bridge_catalogue(app: &App, token: &Value) -> AppResult<Value> {
    if !super::opencode::is_bridge(&app.config, Some(token)) {
        return Err(AppError::refused("Invalid OpenCode bridge identity"));
    }
    let caller = Caller::opencode_bridge();
    let listed: Vec<_> = app
        .mcp_tools
        .listed(Some(&caller))
        .map(|tool| tool.descriptor(Some(&caller)))
        .collect();
    Ok(serde_json::to_value(listed)?)
}

/// A reply carrying a tool's result as the JSON text it returned.
fn answered(id: &Value, result: &RawValue) -> String {
    #[derive(serde::Serialize)]
    struct Answer<'a> {
        id: &'a Value,
        result: &'a RawValue,
    }
    // Writing references to JSON values into a string can't fail.
    serde_json::to_string(&Answer { id, result }).unwrap_or_default()
}

fn failed(id: &Value, message: &str) -> String {
    json!({ "id": id, "error": message }).to_string()
}

/// What the agent sees of a failed request: the message of one it caused,
/// or "Server Error" for a fault, which is reported.
fn shown(error: AppError) -> String {
    if error.status_code().is_client_error() {
        error.client_message()
    } else {
        tracing::error!(%error, "MCP socket request failed");
        "Server Error".to_owned()
    }
}

/// A request `id` as the cancel map keys it, as the TypeScript server's
/// `String(id)` did.
fn key(id: &Value) -> Option<String> {
    match id {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// Reads one line into `line`, without its newline. `Ok(false)` at the end
/// of the stream; an error for a line over [`MAX_LINE`].
async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut Vec<u8>,
) -> std::io::Result<bool> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(!line.is_empty());
        }
        let (taken, done) = match available.iter().position(|&byte| byte == b'\n') {
            Some(end) => (end + 1, true),
            None => (available.len(), false),
        };
        let content = if done { taken - 1 } else { taken };
        if line.len() + content > MAX_LINE {
            return Err(std::io::Error::other("an MCP request line is too long"));
        }
        line.extend_from_slice(&available[..content]);
        reader.consume(taken);
        if done {
            return Ok(true);
        }
    }
}

/// An external MCP server's headers, endpoint or command, for a helper
/// running inside an agent's harness.
async fn helper_op(app: &App, op: &str, request: &Request) -> AppResult<Value> {
    use super::external::service::{self, HelperCaller};
    let server = request
        .server
        .as_deref()
        .filter(|server| !server.is_empty())
        .ok_or_else(|| AppError::refused("missing MCP server ID"))?;
    let caller = match (&request.opencode_bridge, request.identity()) {
        (Some(token), _) => HelperCaller::OpenCodeBridge(token),
        (None, Some(identity)) => HelperCaller::Agent(identity),
        (None, None) => {
            return Err(AppError::refused(
                "MCP server helper has no Patterm agent identity. Restart the agent from Patterm.",
            ));
        }
    };
    service::helper_op(app, op, server, request.rejected.as_deref(), caller).await
}
