//! Strict remote-only Claude Code MCP stdio server (`patterm-sandbox-mcp`),
//! `0600` strict MCP config writer, and host built-in tool guards.
//!
//! Communicates ONLY over the host supervisor's private `0600` Unix domain
//! socket (`UnixIpcServer`). Never receives provider credentials, never reads
//! or executes on the host filesystem/shell, supports `--read-only`, forwards
//! `notifications/cancelled` to remote `shell_cancel`, and fails closed
//! immediately on disconnect.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::oneshot;

pub const MCP_SERVER_NAME: &str = "remote_ws";

pub const READ_ONLY_TOOLS: &[&str] = &[
    "remote_read",
    "remote_list",
    "remote_search",
    "remote_git_status",
    "remote_git_diff",
    "remote_shell_output",
    "remote_shell_list",
];

pub const MUTATING_OR_SHELL_TOOLS: &[&str] = &[
    "remote_write",
    "remote_edit",
    "remote_shell_exec",
    "remote_shell_cancel",
];

/// Host-local built-in Claude Code tools that MUST NEVER be allowlisted for a
/// remote Sprite workspace session.
pub const FORBIDDEN_HOST_BUILTINS: &[&str] = &[
    "Bash",
    "BashOutput",
    "KillShell",
    "PowerShell",
    "Read",
    "Edit",
    "MultiEdit",
    "Write",
    "NotebookEdit",
    "Glob",
    "Grep",
    "LS",
    "WebFetch",
    "WebSearch",
    "ToolSearch",
];

pub fn is_read_only_remote_tool(tool_name: &str) -> bool {
    let bare = strip_remote_prefix(tool_name);
    READ_ONLY_TOOLS.contains(&bare)
}

pub fn is_mutating_remote_tool(tool_name: &str) -> bool {
    let bare = strip_remote_prefix(tool_name);
    MUTATING_OR_SHELL_TOOLS.contains(&bare)
}

pub fn is_remote_ws_tool(tool_name: &str) -> bool {
    let prefix = format!("mcp__{MCP_SERVER_NAME}__");
    tool_name.strip_prefix(&prefix).is_some_and(|bare| {
        READ_ONLY_TOOLS.contains(&bare) || MUTATING_OR_SHELL_TOOLS.contains(&bare)
    })
}

pub fn is_forbidden_host_builtin(tool_name: &str) -> bool {
    FORBIDDEN_HOST_BUILTINS
        .iter()
        .any(|forbidden| forbidden.eq_ignore_ascii_case(tool_name.trim()))
}

/// Validates that an explicit Claude built-in tool allowlist contains zero
/// forbidden host filesystem/shell tools (and does not pass `"default"`).
pub fn validate_claude_builtin_allowlist(allowlist: &[String]) -> Result<()> {
    for tool in allowlist {
        let trimmed = tool.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("default") {
            bail!(
                "refusing Claude built-in allowlist 'default': must specify an explicit safe allowlist or empty list"
            );
        }
        if is_forbidden_host_builtin(trimmed) {
            bail!("refusing forbidden host built-in tool '{trimmed}' in Claude allowlist");
        }
    }
    Ok(())
}

/// Writes an owner-only (`0600`) strict MCP JSON config for Claude Code
/// (`--strict-mcp-config --mcp-config <path>`) exposing ONLY `remote_ws` via
/// `patterm-sandbox-mcp`. Contains zero credentials.
pub fn write_strict_mcp_config(
    path: &Path,
    sandbox_mcp_bin: &Path,
    ipc_socket_path: &Path,
    read_only: bool,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let mut args = vec![
        "--socket".to_owned(),
        ipc_socket_path.to_string_lossy().into_owned(),
    ];
    if read_only {
        args.push("--read-only".to_owned());
    }
    let mcp_json = json!({
        "mcpServers": {
            MCP_SERVER_NAME: {
                "command": sandbox_mcp_bin.to_string_lossy(),
                "args": args,
            }
        }
    });
    let bytes = serde_json::to_vec_pretty(&mcp_json)?;
    write_private_file(path, &bytes)
}

fn strip_remote_prefix(tool_name: &str) -> &str {
    tool_name
        .strip_prefix("mcp__remote_ws__")
        .unwrap_or(tool_name)
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true).mode(0o600);
        let mut file = opts
            .open(path)
            .with_context(|| format!("failed to open {} with 0600 mode", path.display()))?;
        file.write_all(bytes)?;
        file.flush()?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)?;
    }
    Ok(())
}

enum IpcCallError {
    WriteBroken,
    Disconnected,
    Other(anyhow::Error),
}

struct IpcClient {
    writer: Arc<tokio::sync::Mutex<tokio::net::unix::OwnedWriteHalf>>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>,
    next_id: Arc<Mutex<u64>>,
}

impl IpcClient {
    async fn connect(socket_path: &Path) -> Result<Self> {
        let stream = UnixStream::connect(socket_path).await.with_context(|| {
            format!(
                "failed to connect to remote workspace supervisor socket {}",
                socket_path.display()
            )
        })?;
        let (read_half, write_half) = stream.into_split();
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let pending_bg = Arc::clone(&pending);

        tokio::spawn(async move {
            let mut lines = BufReader::new(read_half).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(mut obj) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                let Some(id) = obj.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                let sender = lock(&pending_bg).remove(&id);
                if let Some(tx) = sender {
                    let res = match obj.get("error").and_then(Value::as_str) {
                        Some(msg) => Err(anyhow!("{msg}")),
                        None => Ok(obj
                            .as_object_mut()
                            .and_then(|m| m.remove("result"))
                            .unwrap_or(Value::Null)),
                    };
                    let _ = tx.send(res);
                }
            }
            let mut guard = lock(&pending_bg);
            for (_, tx) in guard.drain() {
                let _ = tx.send(Err(anyhow!(
                    "remote workspace daemon disconnected; refusing host fallback"
                )));
            }
        });

        Ok(Self {
            writer: Arc::new(tokio::sync::Mutex::new(write_half)),
            pending,
            next_id: Arc::new(Mutex::new(0)),
        })
    }

    async fn call_raw(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, IpcCallError> {
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut id_guard = lock(&self.next_id);
            *id_guard += 1;
            let id = *id_guard;
            lock(&self.pending).insert(id, tx);
            id
        };
        let mut line = json!({ "id": id, "method": method, "params": params }).to_string();
        line.push('\n');
        {
            let mut writer = self.writer.lock().await;
            if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                lock(&self.pending).remove(&id);
                return Err(IpcCallError::WriteBroken);
            }
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(err))) => Err(IpcCallError::Other(err)),
            Ok(Err(_)) => Err(IpcCallError::Disconnected),
            Err(_) => {
                lock(&self.pending).remove(&id);
                Err(IpcCallError::Other(anyhow!(
                    "remote workspace call '{method}' timed out"
                )))
            }
        }
    }
}

struct ManagedIpc {
    socket_path: PathBuf,
    client: tokio::sync::Mutex<Arc<IpcClient>>,
}

impl ManagedIpc {
    async fn connect(socket_path: &Path) -> Result<Self> {
        let client = Arc::new(IpcClient::connect(socket_path).await?);
        Ok(Self {
            socket_path: socket_path.to_path_buf(),
            client: tokio::sync::Mutex::new(client),
        })
    }

    /// Calls `method` over the host supervisor Unix socket.
    ///
    /// If the previous Unix socket connection was already broken BEFORE the
    /// request could be written (`WriteBroken`), attempts ONE reconnect ONLY if
    /// the rebound socket reports `status.connected == true` (e.g. after a
    /// supervised server restart). Never silently replays a call that was
    /// already written, and fails closed immediately if disconnected.
    async fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let current = Arc::clone(&*self.client.lock().await);
        match current.call_raw(method, params.clone(), timeout).await {
            Ok(val) => Ok(val),
            Err(IpcCallError::WriteBroken) => {
                let reconnected = IpcClient::connect(&self.socket_path).await.map_err(|_| {
                    anyhow!("remote workspace daemon disconnected; refusing host fallback")
                })?;
                let status = reconnected
                    .call_raw("status", json!({}), Duration::from_secs(5))
                    .await
                    .map_err(|_| {
                        anyhow!("remote workspace daemon disconnected; refusing host fallback")
                    })?;
                if status.get("connected").and_then(Value::as_bool) != Some(true) {
                    bail!("remote workspace daemon disconnected; refusing host fallback");
                }
                let next = Arc::new(reconnected);
                *self.client.lock().await = Arc::clone(&next);
                match next.call_raw(method, params, timeout).await {
                    Ok(val) => Ok(val),
                    Err(IpcCallError::Other(err)) => Err(err),
                    Err(IpcCallError::WriteBroken | IpcCallError::Disconnected) => {
                        bail!("remote workspace daemon disconnected; refusing host fallback")
                    }
                }
            }
            Err(IpcCallError::Disconnected) => {
                bail!("remote workspace daemon disconnected; refusing host fallback")
            }
            Err(IpcCallError::Other(err)) => Err(err),
        }
    }
}

/// Runs the MCP JSON-RPC 2.0 server over stdin/stdout until stdin closes.
pub async fn run_mcp_stdio(socket_path: &Path, read_only: bool) -> Result<()> {
    let ipc = Arc::new(ManagedIpc::connect(socket_path).await?);
    let stdout = Arc::new(tokio::sync::Mutex::new(tokio::io::stdout()));
    let inflight_calls: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));

    let mut stdin_lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = stdin_lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let id = msg.get("id").cloned();
        let method = msg
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        match method.as_str() {
            "initialize" => {
                let protocol = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("2025-03-26");
                if let Some(req_id) = id {
                    write_json_line(
                        &stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": {
                                "protocolVersion": protocol,
                                "capabilities": { "tools": {} },
                                "serverInfo": {
                                    "name": "patterm-remote-workspace",
                                    "version": "0.1.0"
                                }
                            }
                        }),
                    )
                    .await;
                }
            }
            "notifications/initialized" => {}
            "ping" => {
                if let Some(req_id) = id {
                    write_json_line(
                        &stdout,
                        &json!({ "jsonrpc": "2.0", "id": req_id, "result": {} }),
                    )
                    .await;
                }
            }
            "notifications/cancelled" => {
                if let Some(cancelled_id) = params.get("requestId").map(id_key)
                    && let Some(call_id) = lock(&inflight_calls).get(&cancelled_id).cloned()
                {
                    let ipc_clone = Arc::clone(&ipc);
                    tokio::spawn(async move {
                        let _ = ipc_clone
                            .call(
                                "shell_cancel",
                                json!({ "call_id": call_id }),
                                Duration::from_secs(10),
                            )
                            .await;
                    });
                }
            }
            "tools/list" => {
                if let Some(req_id) = id {
                    write_json_line(
                        &stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": { "tools": tool_definitions(read_only) }
                        }),
                    )
                    .await;
                }
            }
            "tools/call" => {
                let Some(req_id) = id else {
                    continue;
                };
                let ipc_clone = Arc::clone(&ipc);
                let stdout_clone = Arc::clone(&stdout);
                let inflight_clone = Arc::clone(&inflight_calls);
                tokio::spawn(async move {
                    let result =
                        handle_tool_call(&ipc_clone, &inflight_clone, &req_id, &params, read_only)
                            .await;
                    write_json_line(
                        &stdout_clone,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": result
                        }),
                    )
                    .await;
                });
            }
            _ => {
                if let Some(req_id) = id {
                    write_json_line(
                        &stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": { "code": -32601, "message": format!("unsupported method: {method}") }
                        }),
                    )
                    .await;
                }
            }
        }
    }
    Ok(())
}

async fn handle_tool_call(
    ipc: &ManagedIpc,
    inflight: &Arc<Mutex<HashMap<String, String>>>,
    req_id: &Value,
    params: &Value,
    read_only: bool,
) -> Value {
    let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let mut arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    if read_only && is_mutating_remote_tool(tool_name) {
        return tool_error(&format!("tool '{tool_name}' is disabled in read-only mode"));
    }

    let daemon_method = match tool_name {
        "remote_read" => "fs_read",
        "remote_write" => "fs_write",
        "remote_edit" => "fs_edit",
        "remote_list" => "fs_list",
        "remote_search" => "fs_search",
        "remote_shell_exec" => "shell_exec",
        "remote_shell_cancel" => "shell_cancel",
        "remote_shell_output" => "shell_output",
        "remote_shell_list" => "shell_list",
        "remote_git_status" => "git_status",
        "remote_git_diff" => "git_diff",
        other => return tool_error(&format!("unknown remote workspace tool '{other}'")),
    };

    let req_key = id_key(req_id);
    let tracked_call_id = if daemon_method == "shell_exec" {
        let cid = arguments
            .get("call_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("mcp-{}", uuid::Uuid::new_v4().simple()));
        if let Some(obj) = arguments.as_object_mut() {
            obj.insert("call_id".to_owned(), json!(cid));
        }
        lock(inflight).insert(req_key.clone(), cid.clone());
        Some(cid)
    } else {
        None
    };

    let outcome = ipc
        .call(daemon_method, arguments, Duration::from_secs(310))
        .await;

    if tracked_call_id.is_some() {
        lock(inflight).remove(&req_key);
    }

    match outcome {
        Ok(val) => {
            let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
            json!({
                "content": [{ "type": "text", "text": text }],
                "isError": false
            })
        }
        Err(err) => tool_error(&err.to_string()),
    }
}

fn tool_error(msg: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": msg }],
        "isError": true
    })
}

fn tool_definitions(read_only: bool) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "remote_read",
            "description": "Read a text file inside the remote Sprite workspace with line numbers.",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "string" },
                    "offset": { "type": "integer", "minimum": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 2000 }
                }
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
        }),
        json!({
            "name": "remote_list",
            "description": "List files inside the remote Sprite workspace, optionally filtered by path and glob.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "string" },
                    "glob": { "type": "string" },
                    "max_entries": { "type": "integer", "minimum": 1, "maximum": 2000 }
                }
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
        }),
        json!({
            "name": "remote_search",
            "description": "Search file contents in the remote Sprite workspace with regular expressions.",
            "inputSchema": {
                "type": "object",
                "required": ["pattern"],
                "additionalProperties": false,
                "properties": {
                    "pattern": { "type": "string" },
                    "path": { "type": "string" },
                    "glob": { "type": "string" },
                    "case_insensitive": { "type": "boolean" },
                    "max_matches": { "type": "integer", "minimum": 1, "maximum": 1000 }
                }
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
        }),
        json!({
            "name": "remote_git_status",
            "description": "Show git HEAD and porcelain status in the remote Sprite workspace.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
        }),
        json!({
            "name": "remote_git_diff",
            "description": "Show git diff inside the remote Sprite workspace.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "ref": { "type": "string" },
                    "staged": { "type": "boolean" },
                    "path": { "type": "string" }
                }
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
        }),
        json!({
            "name": "remote_shell_output",
            "description": "Read incremental stdout, stderr, and status of a background remote shell job.",
            "inputSchema": {
                "type": "object",
                "required": ["job_id"],
                "additionalProperties": false,
                "properties": {
                    "job_id": { "type": "string" },
                    "stdout_offset": { "type": "integer", "minimum": 0 },
                    "stderr_offset": { "type": "integer", "minimum": 0 }
                }
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
        }),
        json!({
            "name": "remote_shell_list",
            "description": "List tracked background shell jobs in the remote Sprite workspace.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
        }),
    ];

    if !read_only {
        tools.extend([
            json!({
                "name": "remote_write",
                "description": "Atomically create or overwrite a text file inside the remote Sprite workspace.",
                "inputSchema": {
                    "type": "object",
                    "required": ["path", "content"],
                    "additionalProperties": false,
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    }
                },
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
            }),
            json!({
                "name": "remote_edit",
                "description": "Replace an exact string inside a file in the remote Sprite workspace.",
                "inputSchema": {
                    "type": "object",
                    "required": ["path", "old_string", "new_string"],
                    "additionalProperties": false,
                    "properties": {
                        "path": { "type": "string" },
                        "old_string": { "type": "string" },
                        "new_string": { "type": "string" },
                        "replace_all": { "type": "boolean" }
                    }
                },
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
            }),
            json!({
                "name": "remote_shell_exec",
                "description": "Run a shell command in the remote Sprite microVM starting in a scoped cwd within the workspace, with timeout or background mode.",
                "inputSchema": {
                    "type": "object",
                    "required": ["command"],
                    "additionalProperties": false,
                    "properties": {
                        "command": { "type": "string" },
                        "cwd": { "type": "string" },
                        "timeout_ms": { "type": "integer", "minimum": 500, "maximum": 300000 },
                        "background": { "type": "boolean" },
                        "call_id": { "type": "string" }
                    }
                },
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
            }),
            json!({
                "name": "remote_shell_cancel",
                "description": "Terminate a running foreground or background shell process group in the remote Sprite workspace.",
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "call_id": { "type": "string" },
                        "job_id": { "type": "string" }
                    }
                },
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
            }),
        ]);
    }
    tools
}

async fn write_json_line(stdout: &Arc<tokio::sync::Mutex<tokio::io::Stdout>>, value: &Value) {
    let mut line = value.to_string();
    line.push('\n');
    let mut guard = stdout.lock().await;
    let _ = guard.write_all(line.as_bytes()).await;
    let _ = guard.flush().await;
}

fn id_key(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}
