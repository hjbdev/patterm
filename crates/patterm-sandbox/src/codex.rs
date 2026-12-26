//! Provider-independent remote Codex `exec-server` probing/bootstrapping and
//! scoped loopback WebSocket bridge for sandboxed Codex sessions.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::driver::{ExecStreamEvent, SandboxDriver};
use crate::source::shell_quote;

/// Default Codex `environment/add` connection timeout (milliseconds).
pub const DEFAULT_CODEX_CONNECT_TIMEOUT_MS: u64 = 20_000;

/// Default pinned Codex CLI version bootstrapped if missing inside a sandbox.
pub const DEFAULT_PINNED_CODEX_VERSION: &str = "0.118.0";

const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_BRIDGE_LINE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCodexInfo {
    pub binary_path: String,
    pub version: String,
    pub bootstrapped: bool,
}

/// Ensures a Codex CLI binary supporting `exec-server --listen stdio` is
/// available inside the sandbox instance. Never assumes Codex is preinstalled:
/// if missing (or lacking `exec-server`), bootstraps `pinned_version` for the
/// instance's architecture without transferring any credentials.
pub async fn ensure_remote_codex(
    driver: &dyn SandboxDriver,
    instance_name: &str,
    pinned_version: &str,
    override_remote_bin: Option<&str>,
) -> Result<RemoteCodexInfo> {
    if pinned_version.is_empty()
        || !pinned_version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        bail!("invalid pinned Codex version '{pinned_version}'");
    }

    let explicit_check = match override_remote_bin {
        Some(bin) => format!("CANDIDATE={}", shell_quote(bin)),
        None => "CANDIDATE=\"\"".to_owned(),
    };
    let script = format!(
        "set -eu\n\
         PINNED={pinned}\n\
         {explicit_check}\n\
         probe_bin() {{\n\
           b=\"$1\"\n\
           [ -n \"$b\" ] || return 1\n\
           [ -x \"$b\" ] || return 1\n\
           \"$b\" exec-server --help >/dev/null 2>&1 || return 1\n\
           ver=\"$(\"$b\" --version 2>/dev/null | head -n 1 || true)\"\n\
           [ -n \"$ver\" ] || return 1\n\
           printf '%s\\n%s\\n' \"$b\" \"$ver\"\n\
           return 0\n\
         }}\n\
         if [ -n \"$CANDIDATE\" ]; then\n\
           if out=\"$(probe_bin \"$CANDIDATE\")\"; then\n\
             printf 'existing\\n%s\\n' \"$out\"\n\
             exit 0\n\
           fi\n\
           echo \"configured remote codex binary is not compatible: $CANDIDATE\" >&2\n\
           exit 1\n\
         fi\n\
         for p in \"$(command -v codex 2>/dev/null || true)\" \"$HOME/.local/bin/codex\" \"$HOME/.local/codex-npm/node_modules/.bin/codex\" \"/usr/local/bin/codex\"; do\n\
           if out=\"$(probe_bin \"$p\")\"; then\n\
             printf 'existing\\n%s\\n' \"$out\"\n\
             exit 0\n\
           fi\n\
         done\n\
         mkdir -p \"$HOME/.local/bin\"\n\
         arch=\"$(uname -m)\"\n\
         case \"$arch\" in\n\
           x86_64|amd64) target=\"x86_64-unknown-linux-musl\" ;;\n\
           aarch64|arm64) target=\"aarch64-unknown-linux-musl\" ;;\n\
           *) echo \"unsupported remote architecture: $arch\" >&2; exit 1 ;;\n\
         esac\n\
         tmp=\"$(mktemp -d)\"\n\
         trap 'rm -rf \"$tmp\"' EXIT\n\
         tarball=\"codex-$target.tar.gz\"\n\
         url=\"https://github.com/openai/codex/releases/download/rust-v$PINNED/$tarball\"\n\
         if command -v curl >/dev/null 2>&1 && curl -fsSL \"$url\" -o \"$tmp/$tarball\"; then\n\
           tar -xzf \"$tmp/$tarball\" -C \"$tmp\"\n\
           bin=\"$(find \"$tmp\" -maxdepth 2 -type f \\( -name \"codex-$target\" -o -name codex \\) | head -n 1)\"\n\
           if [ -n \"$bin\" ]; then\n\
             install -m 0755 \"$bin\" \"$HOME/.local/bin/codex\"\n\
             if out=\"$(probe_bin \"$HOME/.local/bin/codex\")\"; then\n\
               printf 'bootstrapped\\n%s\\n' \"$out\"\n\
               exit 0\n\
             fi\n\
           fi\n\
         fi\n\
         if command -v npm >/dev/null 2>&1; then\n\
           npm install --no-audit --no-fund --prefix \"$HOME/.local/codex-npm\" \"@openai/codex@$PINNED\" >&2\n\
           npm_bin=\"$HOME/.local/codex-npm/node_modules/.bin/codex\"\n\
           if out=\"$(probe_bin \"$npm_bin\")\"; then\n\
             printf 'bootstrapped\\n%s\\n' \"$out\"\n\
             exit 0\n\
           fi\n\
         fi\n\
         echo \"failed to locate or bootstrap pinned codex $PINNED\" >&2\n\
         exit 1\n",
        pinned = shell_quote(pinned_version),
    );

    let out = driver
        .exec(
            instance_name,
            &["sh".to_owned()],
            None,
            &[],
            Some(script.as_bytes()),
            Duration::from_secs(180),
        )
        .await?;
    if out.exit_code != 0 {
        bail!(
            "remote Codex probe/bootstrap failed (exit {}): {}",
            out.exit_code,
            out.stderr_lossy().trim()
        );
    }
    let stdout = out.stdout_lossy();
    let lines: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 3 {
        bail!("unexpected remote Codex probe output: '{stdout}'");
    }
    Ok(RemoteCodexInfo {
        bootstrapped: lines[0] == "bootstrapped",
        binary_path: lines[1].to_owned(),
        version: lines[2].to_owned(),
    })
}

/// Session-scoped loopback bridge connecting host `codex app-server` to a
/// remote sandbox's `codex exec-server --listen stdio` using a fresh 32-byte
/// random bearer capability token (constant-time SHA-256 verification).
///
/// When the remote exec stream drops or [`Self::close`] runs, active loopback
/// connections are closed and no new connections are accepted so Codex
/// `environment/status` transitions away from `ready`.
pub struct CodexSandboxBridge {
    local_port: u16,
    capability_token: String,
    environment_id: String,
    remote_dir: String,
    connected: Arc<AtomicBool>,
    disconnected_rx: watch::Receiver<bool>,
    shutdown_tx: watch::Sender<bool>,
    stderr_tail: Arc<Mutex<String>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl fmt::Debug for CodexSandboxBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodexSandboxBridge")
            .field("ws_url", &self.ws_url())
            .field("environment_id", &self.environment_id)
            .field("remote_dir", &self.remote_dir)
            .field("connected", &self.is_connected())
            .field("capability_token", &"<redacted>")
            .finish()
    }
}

impl CodexSandboxBridge {
    pub async fn start(
        driver: Arc<dyn SandboxDriver>,
        instance_name: &str,
        remote_codex: &RemoteCodexInfo,
        remote_dir: &str,
        environment_id: impl Into<String>,
    ) -> Result<Self> {
        let environment_id = environment_id.into();
        if environment_id.trim().is_empty() {
            bail!("Codex environment_id must be non-empty");
        }
        crate::driver::validate_owned_instance_name(driver.owned_prefix(), instance_name)?;

        let mut token_bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut token_bytes);
        let capability_token = hex::encode(token_bytes);
        let expected_sha256: [u8; 32] = Sha256::digest(capability_token.as_bytes()).into();

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("failed to bind loopback Codex exec-server bridge")?;
        let local_port = listener
            .local_addr()
            .context("failed to read Codex bridge local address")?
            .port();

        let connected = Arc::new(AtomicBool::new(true));
        let (disconnected_tx, disconnected_rx) = watch::channel(false);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let stderr_tail = Arc::new(Mutex::new(String::new()));

        let instance_owned = instance_name.to_owned();
        let remote_codex_bin = remote_codex.binary_path.clone();
        let remote_dir_owned = remote_dir.to_owned();
        let connected_for_task = Arc::clone(&connected);
        let disconnected_tx_for_task = disconnected_tx.clone();
        let shutdown_tx_for_task = shutdown_tx.clone();
        let stderr_tail_for_task = Arc::clone(&stderr_tail);

        let task = tokio::spawn(async move {
            let mut active = Vec::<tokio::task::JoinHandle<()>>::new();
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((socket, _)) = accepted else {
                            break;
                        };
                        if !connected_for_task.load(Ordering::SeqCst) {
                            drop(socket);
                            break;
                        }
                        let _ = socket.set_nodelay(true);
                        let driver = Arc::clone(&driver);
                        let instance_name = instance_owned.clone();
                        let remote_codex_bin = remote_codex_bin.clone();
                        let remote_dir = remote_dir_owned.clone();
                        let mut conn_shutdown = shutdown_rx.clone();
                        let connected_flag = Arc::clone(&connected_for_task);
                        let disconnect_signal = disconnected_tx_for_task.clone();
                        let shutdown_signal = shutdown_tx_for_task.clone();
                        let stderr_slot = Arc::clone(&stderr_tail_for_task);

                        let handle = tokio::spawn(async move {
                            let outcome = bridge_ws_to_exec_stdio(
                                socket,
                                expected_sha256,
                                driver.as_ref(),
                                &instance_name,
                                &remote_codex_bin,
                                &remote_dir,
                                &mut conn_shutdown,
                                &stderr_slot,
                            )
                            .await;
                            if matches!(outcome, BridgeExit::RemoteDisconnected) {
                                connected_flag.store(false, Ordering::SeqCst);
                                let _ = disconnect_signal.send(true);
                                let _ = shutdown_signal.send(true);
                            }
                        });
                        active.retain(|h| !h.is_finished());
                        active.push(handle);
                    }
                }
            }
            connected_for_task.store(false, Ordering::SeqCst);
            let _ = disconnected_tx_for_task.send(true);
            for handle in active {
                let _ = tokio::time::timeout(Duration::from_millis(800), handle).await;
            }
        });

        Ok(Self {
            local_port,
            capability_token,
            environment_id,
            remote_dir: remote_dir.to_owned(),
            connected,
            disconnected_rx,
            shutdown_tx,
            stderr_tail,
            task: Some(task),
        })
    }

    pub fn ws_url(&self) -> String {
        format!("ws://127.0.0.1:{}", self.local_port)
    }

    pub fn capability_token(&self) -> &str {
        &self.capability_token
    }

    pub fn environment_id(&self) -> &str {
        &self.environment_id
    }

    pub fn remote_dir(&self) -> &str {
        &self.remote_dir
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
        match self.stderr_tail.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    pub async fn close(mut self) {
        self.connected.store(false, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
    }
}

impl Drop for CodexSandboxBridge {
    fn drop(&mut self) {
        self.connected.store(false, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
    }
}

enum BridgeExit {
    LocalClosedOrUnauthorized,
    RemoteDisconnected,
    ShutdownRequested,
}

#[allow(clippy::too_many_arguments)]
async fn bridge_ws_to_exec_stdio(
    socket: TcpStream,
    expected_token_sha256: [u8; 32],
    driver: &dyn SandboxDriver,
    instance_name: &str,
    remote_codex_bin: &str,
    remote_dir: &str,
    shutdown_rx: &mut watch::Receiver<bool>,
    stderr_tail: &Arc<Mutex<String>>,
) -> BridgeExit {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_FRAME_BYTES))
        .max_frame_size(Some(MAX_WS_FRAME_BYTES));

    // Authenticate local loopback caller with constant-time SHA-256 comparison
    // BEFORE opening any remote exec session.
    let Ok(local_ws) = tokio_tungstenite::accept_hdr_async_with_config(
        socket,
        move |req: &Request, resp: Response| -> std::result::Result<Response, ErrorResponse> {
            let authorized = req
                .headers()
                .get(reqwest::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .map(|raw| {
                    let digest: [u8; 32] = Sha256::digest(raw.as_bytes()).into();
                    bool::from(digest.ct_eq(&expected_token_sha256))
                })
                .unwrap_or(false);
            if !authorized {
                let mut err = ErrorResponse::new(Some("unauthorized capability token".to_owned()));
                *err.status_mut() = StatusCode::UNAUTHORIZED;
                return Err(err);
            }
            Ok(resp)
        },
        Some(config),
    )
    .await
    else {
        return BridgeExit::LocalClosedOrUnauthorized;
    };

    let argv = vec![
        remote_codex_bin.to_owned(),
        "exec-server".to_owned(),
        "--listen".to_owned(),
        "stdio".to_owned(),
    ];
    let mut remote = match driver
        .open_exec_stream(instance_name, &argv, Some(remote_dir), &[])
        .await
    {
        Ok(stream) => stream,
        Err(err) => {
            append_stderr_tail(
                stderr_tail,
                &format!("remote exec-server connect failed: {err}\n"),
            );
            let (mut local_sink, _) = local_ws.split();
            let _ = local_sink.close().await;
            return BridgeExit::RemoteDisconnected;
        }
    };

    let (mut local_sink, mut local_stream) = local_ws.split();
    let mut stdout_buf = Vec::<u8>::new();

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let _ = remote.send_stdin_eof().await;
                    remote.close().await;
                    let _ = local_sink.close().await;
                    return BridgeExit::ShutdownRequested;
                }
            }
            local_msg = local_stream.next() => {
                match local_msg {
                    Some(Ok(Message::Text(text))) => {
                        let mut bytes = text.as_bytes().to_vec();
                        if !bytes.ends_with(b"\n") {
                            bytes.push(b'\n');
                        }
                        if remote.send_stdin(&bytes).await.is_err() {
                            let _ = local_sink.close().await;
                            return BridgeExit::RemoteDisconnected;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = local_sink.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                        let _ = remote.send_stdin_eof().await;
                        remote.close().await;
                        return BridgeExit::LocalClosedOrUnauthorized;
                    }
                    _ => {}
                }
            }
            remote_ev = remote.recv() => {
                match remote_ev {
                    Some(Ok(ExecStreamEvent::Stdout(payload))) => {
                        stdout_buf.extend_from_slice(&payload);
                        if stdout_buf.len() > MAX_BRIDGE_LINE_BYTES {
                            let _ = local_sink.close().await;
                            remote.close().await;
                            return BridgeExit::RemoteDisconnected;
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
                            if let Ok(text) = String::from_utf8(line)
                                && local_sink.send(Message::Text(text.into())).await.is_err()
                            {
                                let _ = remote.send_stdin_eof().await;
                                remote.close().await;
                                return BridgeExit::LocalClosedOrUnauthorized;
                            }
                        }
                    }
                    Some(Ok(ExecStreamEvent::Stderr(payload))) => {
                        let chunk = String::from_utf8_lossy(&payload);
                        append_stderr_tail(stderr_tail, &chunk);
                    }
                    Some(Ok(ExecStreamEvent::Exit(_))) | None | Some(Err(_)) => {
                        let _ = local_sink.close().await;
                        return BridgeExit::RemoteDisconnected;
                    }
                }
            }
        }
    }
}

fn append_stderr_tail(stderr_tail: &Arc<Mutex<String>>, chunk: &str) {
    let mut guard = match stderr_tail.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    guard.push_str(chunk);
    if guard.len() > 8192 {
        let mut cut = guard.len() - 8192;
        while !guard.is_char_boundary(cut) {
            cut += 1;
        }
        guard.drain(..cut);
    }
}
