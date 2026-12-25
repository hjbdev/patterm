//! Remote pure-Rust workspace daemon bootstrapping/reuse, multiplexed JSON-RPC
//! client over Sprites 2 `/exec`, private host Unix IPC server, and distributed
//! helper binary discovery.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::source::shell_quote;
use crate::sprites::{
    STREAM_EXIT, STREAM_STDERR, STREAM_STDIN, STREAM_STDIN_EOF, STREAM_STDOUT, SpritesClient,
};

pub const WS_DAEMON_BINARY_NAME: &str = "patterm-ws-daemon";
pub const SANDBOX_MCP_BINARY_NAME: &str = "patterm-sandbox-mcp";

const WS_DAEMON_RS: &str = include_str!("bin/ws_daemon.rs");
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const STDIN_CHUNK_BYTES: usize = 256 * 1024;
const MAX_DAEMON_BINARY_BYTES: u64 = 32 * 1024 * 1024;

/// Discovers the distributed `patterm-ws-daemon` binary beside the current
/// executable (or via `PATTERM_WS_DAEMON_BIN`).
pub fn resolve_ws_daemon_binary() -> Option<PathBuf> {
    resolve_helper_binary("PATTERM_WS_DAEMON_BIN", WS_DAEMON_BINARY_NAME)
}

/// Discovers the distributed `patterm-sandbox-mcp` stdio MCP binary beside the
/// current executable (or via `PATTERM_SANDBOX_MCP_BIN`).
pub fn resolve_sandbox_mcp_binary() -> Option<PathBuf> {
    resolve_helper_binary("PATTERM_SANDBOX_MCP_BIN", SANDBOX_MCP_BINARY_NAME)
}

fn resolve_helper_binary(env_var: &str, binary_name: &str) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var(env_var) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let exe = std::env::current_exe().ok()?;
    let sibling = exe.with_file_name(binary_name);
    if sibling.is_file() {
        return Some(sibling);
    }
    // Support Rust integration/unit test binaries located in `target/<profile>/deps/`.
    if let Some(parent_dir) = exe.parent().and_then(Path::parent) {
        let up = parent_dir.join(binary_name);
        if up.is_file() {
            return Some(up);
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDaemonBootstrap {
    pub remote_binary_path: String,
    pub daemon_version: String,
    pub bootstrap_method: String,
    pub uploaded_bytes: usize,
}

/// Ensures the pure-Rust `patterm-ws-daemon` binary is ready inside the remote
/// Sprite:
/// 1. Reuses an already-installed remote binary at `/tmp/patterm-ws-daemon-<id>`
///    when reconnecting if `<remote_bin> --version` succeeds.
/// 2. Uploads `local_daemon_bin` over Sprites 2 `/exec` stdin (`binary-upload`)
///    and verifies `<remote_bin> --version`.
/// 3. Falls back to streaming the embedded zero-dependency `ws_daemon.rs` and
///    compiling remotely with `rustc --edition 2021 -O` (`remote-rustc-std`).
pub async fn bootstrap_remote_daemon(
    client: &SpritesClient,
    sprite_name: &str,
    instance_id: &str,
    local_daemon_bin: Option<&Path>,
) -> Result<RemoteDaemonBootstrap> {
    let clean_id = sanitize_instance_id(instance_id)?;
    let remote_binary_path = format!("/tmp/patterm-ws-daemon-{clean_id}");

    // 1. Reuse existing remote binary on reconnect if already executable.
    let probe = client
        .exec(
            sprite_name,
            &[remote_binary_path.clone(), "--version".to_owned()],
            None,
            &[],
            None,
            Duration::from_secs(20),
        )
        .await;
    if let Ok(out) = probe
        && out.exit_code == 0
    {
        let daemon_version = out
            .stdout_lossy()
            .lines()
            .last()
            .unwrap_or(WS_DAEMON_BINARY_NAME)
            .trim()
            .to_owned();
        if !daemon_version.is_empty() {
            return Ok(RemoteDaemonBootstrap {
                remote_binary_path,
                daemon_version,
                bootstrap_method: "reused".to_owned(),
                uploaded_bytes: 0,
            });
        }
    }

    // 2. Primary install path: stream locally built Rust binary over /exec stdin.
    if let Some(local_bin) = local_daemon_bin
        && local_bin.is_file()
    {
        let bin_len = std::fs::metadata(local_bin)
            .with_context(|| format!("failed to stat local daemon binary {}", local_bin.display()))?
            .len();
        let upload_cmd = format!(
            "tmp={p}.tmp.$$; trap 'rm -f \"$tmp\"' EXIT; cat > \"$tmp\" && chmod 0700 \"$tmp\" && mv -f \"$tmp\" {p} && {p} --version",
            p = shell_quote(&remote_binary_path)
        );
        let upload = client
            .exec_with_stdin_file(
                sprite_name,
                &["sh".to_owned(), "-c".to_owned(), upload_cmd],
                None,
                &[],
                local_bin,
                MAX_DAEMON_BINARY_BYTES,
                Duration::from_secs(120),
            )
            .await?;
        if upload.exit_code == 0 {
            let daemon_version = upload
                .stdout_lossy()
                .lines()
                .last()
                .unwrap_or(WS_DAEMON_BINARY_NAME)
                .trim()
                .to_owned();
            return Ok(RemoteDaemonBootstrap {
                remote_binary_path,
                daemon_version,
                bootstrap_method: "binary-upload".to_owned(),
                uploaded_bytes: usize::try_from(bin_len).unwrap_or(usize::MAX),
            });
        }
    }

    // 3. Fallback path: stream embedded zero-dependency Rust source and compile with `rustc -O`.
    let remote_src_path = format!("/tmp/patterm-ws-daemon-{clean_id}.rs");
    let src_bytes = WS_DAEMON_RS.as_bytes();
    let compile_cmd = format!(
        "set -eu; tmp={bin}.tmp.$$; trap 'rm -f {src} \"$tmp\"' EXIT; cat > {src}; \
         rustc --edition 2021 -O {src} -o \"$tmp\"; chmod 0700 \"$tmp\"; mv -f \"$tmp\" {bin}; {bin} --version",
        src = shell_quote(&remote_src_path),
        bin = shell_quote(&remote_binary_path),
    );
    let compiled = client
        .exec(
            sprite_name,
            &["sh".to_owned(), "-c".to_owned(), compile_cmd],
            None,
            &[],
            Some(src_bytes),
            Duration::from_secs(120),
        )
        .await?;
    if compiled.exit_code != 0 {
        bail!(
            "failed to bootstrap Rust workspace daemon remotely (exit {}): {}",
            compiled.exit_code,
            compiled.stderr_lossy().trim()
        );
    }
    let daemon_version = compiled
        .stdout_lossy()
        .lines()
        .last()
        .unwrap_or(WS_DAEMON_BINARY_NAME)
        .trim()
        .to_owned();
    Ok(RemoteDaemonBootstrap {
        remote_binary_path,
        daemon_version,
        bootstrap_method: "remote-rustc-std".to_owned(),
        uploaded_bytes: src_bytes.len(),
    })
}

fn sanitize_instance_id(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 80
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || trimmed.starts_with('.')
    {
        bail!("invalid daemon instance_id '{raw}'");
    }
    Ok(trimmed.to_owned())
}

struct SharedDaemonState {
    next_id: u64,
    pending: HashMap<u64, oneshot::Sender<Result<Value>>>,
    stderr_tail: String,
}

/// Live multiplexed JSON-RPC 2.0 connection to the remote Rust
/// `patterm-ws-daemon` binary over Sprites 2 `WS(S) /v1/sprites/{name}/exec`.
#[derive(Clone)]
pub struct WorkspaceDaemonClient {
    writer: mpsc::UnboundedSender<String>,
    state: Arc<Mutex<SharedDaemonState>>,
    connected: Arc<AtomicBool>,
    disconnected_rx: watch::Receiver<bool>,
    shutdown_tx: watch::Sender<bool>,
    task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl WorkspaceDaemonClient {
    pub async fn connect(
        client: &SpritesClient,
        sprite_name: &str,
        remote_binary_path: &str,
        remote_root: &str,
    ) -> Result<Self> {
        let argv = vec![
            remote_binary_path.to_owned(),
            "--root".to_owned(),
            remote_root.to_owned(),
        ];
        let ws = client
            .open_exec_stream(sprite_name, &argv, Some(remote_root), &[])
            .await?;

        let (mut ws_sink, mut ws_stream) = ws.split();
        let (writer, mut rx) = mpsc::unbounded_channel::<String>();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let (disconnected_tx, disconnected_rx) = watch::channel(false);
        let state = Arc::new(Mutex::new(SharedDaemonState {
            next_id: 0,
            pending: HashMap::new(),
            stderr_tail: String::new(),
        }));
        let connected = Arc::new(AtomicBool::new(true));

        let state_bg = Arc::clone(&state);
        let connected_bg = Arc::clone(&connected);
        let task = tokio::spawn(async move {
            let mut stdout_buf = Vec::<u8>::new();
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            let _ = ws_sink.send(Message::Binary(vec![STREAM_STDIN_EOF].into())).await;
                            let _ = ws_sink.close().await;
                            break;
                        }
                    }
                    maybe_line = rx.recv() => {
                        let Some(mut line) = maybe_line else {
                            let _ = ws_sink.send(Message::Binary(vec![STREAM_STDIN_EOF].into())).await;
                            let _ = ws_sink.close().await;
                            break;
                        };
                        if !line.ends_with('\n') {
                            line.push('\n');
                        }
                        let mut failed = false;
                        for chunk in line.as_bytes().chunks(STDIN_CHUNK_BYTES) {
                            let mut frame = Vec::with_capacity(1 + chunk.len());
                            frame.push(STREAM_STDIN);
                            frame.extend_from_slice(chunk);
                            if ws_sink.send(Message::Binary(frame.into())).await.is_err() {
                                failed = true;
                                break;
                            }
                        }
                        if failed {
                            break;
                        }
                    }
                    maybe_frame = ws_stream.next() => {
                        match maybe_frame {
                            Some(Ok(Message::Binary(data))) if !data.is_empty() => {
                                let tag = data[0];
                                let payload = &data[1..];
                                match tag {
                                    STREAM_STDOUT => {
                                        stdout_buf.extend_from_slice(payload);
                                        if stdout_buf.len() > MAX_LINE_BYTES {
                                            break;
                                        }
                                        while let Some(pos) = stdout_buf.iter().position(|&b| b == b'\n') {
                                            let mut line: Vec<u8> = stdout_buf.drain(..=pos).collect();
                                            line.pop();
                                            if line.last() == Some(&b'\r') {
                                                line.pop();
                                            }
                                            if line.is_empty() {
                                                continue;
                                            }
                                            if let Ok(text) = std::str::from_utf8(&line) {
                                                dispatch_daemon_reply(&state_bg, text);
                                            }
                                        }
                                    }
                                    STREAM_STDERR => {
                                        let chunk = String::from_utf8_lossy(payload);
                                        let mut guard = lock(&state_bg);
                                        guard.stderr_tail.push_str(&chunk);
                                        if guard.stderr_tail.len() > 8192 {
                                            let mut cut = guard.stderr_tail.len() - 8192;
                                            while !guard.stderr_tail.is_char_boundary(cut) {
                                                cut += 1;
                                            }
                                            guard.stderr_tail.drain(..cut);
                                        }
                                    }
                                    STREAM_EXIT => break,
                                    _ => {}
                                }
                            }
                            Some(Ok(Message::Ping(payload))) => {
                                let _ = ws_sink.send(Message::Pong(payload)).await;
                            }
                            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                            _ => {}
                        }
                    }
                }
            }
            connected_bg.store(false, Ordering::SeqCst);
            let _ = disconnected_tx.send(true);
            let mut guard = lock(&state_bg);
            for (_, tx) in guard.pending.drain() {
                let _ = tx.send(Err(anyhow!(
                    "remote workspace daemon disconnected; refusing host fallback"
                )));
            }
        });

        let daemon = Self {
            writer,
            state,
            connected,
            disconnected_rx,
            shutdown_tx,
            task: Arc::new(Mutex::new(Some(task))),
        };
        let ping = daemon
            .call("ping", json!({}), Duration::from_secs(15))
            .await
            .with_context(|| {
                format!(
                    "remote workspace daemon ping failed (stderr: {})",
                    daemon.stderr_tail()
                )
            })?;
        if ping.get("ok").and_then(Value::as_bool) != Some(true) {
            bail!("remote workspace daemon ping returned unexpected payload: {ping}");
        }
        Ok(daemon)
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub async fn wait_disconnected(&self) {
        let mut rx = self.disconnected_rx.clone();
        if *rx.borrow() || !self.is_connected() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() || !self.is_connected() {
                return;
            }
        }
    }

    pub fn stderr_tail(&self) -> String {
        lock(&self.state).stderr_tail.clone()
    }

    pub async fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        if !self.is_connected() {
            bail!("remote workspace daemon disconnected; refusing host fallback");
        }
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut guard = lock(&self.state);
            if !self.is_connected() {
                bail!("remote workspace daemon disconnected; refusing host fallback");
            }
            guard.next_id += 1;
            let id = guard.next_id;
            guard.pending.insert(id, tx);
            id
        };
        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if self.writer.send(frame.to_string()).is_err() {
            lock(&self.state).pending.remove(&id);
            bail!("remote workspace daemon disconnected; refusing host fallback");
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => bail!("remote workspace daemon disconnected; refusing host fallback"),
            Err(_) => {
                lock(&self.state).pending.remove(&id);
                bail!("remote workspace daemon RPC '{method}' timed out");
            }
        }
    }

    pub async fn close(&self) {
        self.connected.store(false, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
        let handle = lock(&self.task).take();
        if let Some(h) = handle {
            let _ = tokio::time::timeout(Duration::from_secs(3), h).await;
        }
    }
}

/// Private host-only `0600` Unix socket server proxying requests from
/// `patterm-sandbox-mcp` and `patterm-harness` liveness checks to the active
/// [`WorkspaceDaemonClient`] without exposing provider credentials.
///
/// Supports:
/// - `{"id":1,"method":"status","params":{}}` -> instant local liveness reply
///   `{"id":1,"result":{"connected":true|false}}` with zero network RTT.
/// - `{"id":1,"method":"ping","params":{}}` -> live round-trip to remote
///   `patterm-ws-daemon`.
/// - All workspace daemon RPC methods (`fs_*`, `shell_*`, `git_*`).
/// - [`Self::swap_daemon`] for seamless reconnects.
pub struct UnixIpcServer {
    socket_path: PathBuf,
    daemon: Arc<RwLock<WorkspaceDaemonClient>>,
    shutdown_tx: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl UnixIpcServer {
    pub fn start(runtime_dir: &Path, daemon: WorkspaceDaemonClient) -> Result<Self> {
        Self::start_at(runtime_dir.join("ws-daemon.sock"), daemon)
    }

    pub fn start_at(socket_path: PathBuf, daemon: WorkspaceDaemonClient) -> Result<Self> {
        if let Some(parent) = socket_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let _ = std::fs::remove_file(&socket_path);
        let listener = UnixListener::bind(&socket_path)
            .with_context(|| format!("failed to bind {}", socket_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600));
        }

        let daemon_slot = Arc::new(RwLock::new(daemon));
        let daemon_for_task = Arc::clone(&daemon_slot);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            break;
                        };
                        let slot = Arc::clone(&daemon_for_task);
                        let mut client_shutdown = shutdown_rx.clone();
                        tokio::spawn(async move {
                            let _ = handle_unix_ipc_client(stream, slot, &mut client_shutdown).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            socket_path,
            daemon: daemon_slot,
            shutdown_tx,
            task: Some(task),
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn is_connected(&self) -> bool {
        read_lock(&self.daemon).is_connected()
    }

    pub fn swap_daemon(&self, new_daemon: WorkspaceDaemonClient) {
        *write_lock(&self.daemon) = new_daemon;
    }

    pub async fn close(mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

impl Drop for UnixIpcServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

async fn handle_unix_ipc_client(
    stream: UnixStream,
    daemon_slot: Arc<RwLock<WorkspaceDaemonClient>>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let (read_half, write_half) = stream.into_split();
    let writer = Arc::new(tokio::sync::Mutex::new(write_half));
    let mut lines = BufReader::new(read_half).lines();

    loop {
        let line = tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            next = lines.next_line() => {
                match next {
                    Ok(Some(line)) => line,
                    Ok(None) | Err(_) => break,
                }
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        if method == "status" {
            let connected = read_lock(&daemon_slot).is_connected();
            let reply = json!({ "id": id, "result": { "connected": connected } });
            let mut out = reply.to_string();
            out.push('\n');
            let mut guard = writer.lock().await;
            if guard.write_all(out.as_bytes()).await.is_err() || guard.flush().await.is_err() {
                break;
            }
            continue;
        }

        let daemon = read_lock(&daemon_slot).clone();
        let writer = Arc::clone(&writer);
        tokio::spawn(async move {
            let reply = match daemon.call(&method, params, Duration::from_secs(310)).await {
                Ok(result) => json!({ "id": id, "result": result }),
                Err(err) => json!({ "id": id, "error": err.to_string() }),
            };
            let mut out = reply.to_string();
            out.push('\n');
            let mut guard = writer.lock().await;
            let _ = guard.write_all(out.as_bytes()).await;
            let _ = guard.flush().await;
        });
    }
    Ok(())
}

fn dispatch_daemon_reply(state: &Arc<Mutex<SharedDaemonState>>, text: &str) {
    let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let Some(id) = obj.get("id").and_then(Value::as_u64) else {
        return;
    };
    let sender = lock(state).pending.remove(&id);
    let Some(tx) = sender else {
        return;
    };
    let outcome = match obj.remove("error") {
        Some(err) => {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| err.to_string());
            Err(anyhow!("{msg}"))
        }
        None => Ok(obj.remove("result").unwrap_or(Value::Null)),
    };
    let _ = tx.send(outcome);
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn read_lock<T>(rw: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    match rw.read() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn write_lock<T>(rw: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    match rw.write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}
