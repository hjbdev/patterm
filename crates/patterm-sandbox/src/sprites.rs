//! Direct Sprites 2 HTTP/WebSocket API client (`Sprites-Api-Version: 2026-12-01`),
//! owned-prefix safety enforcement, verified deletion, credential hygiene, and
//! scoped loopback WebSocket <-> Sprites `/exec` stdio bridging.
//!
//! Uses only Sprites 2 `2026-12-01` routes:
//! - `GET /v1/sprites`
//! - `POST /v1/sprites`
//! - `GET /v1/sprites/{name}`
//! - `DELETE /v1/sprites/{name}`
//! - `WS(S) /v1/sprites/{name}/exec` (non-TTY binary stream protocol)

use std::fmt;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq as _;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// Product-facing provider label.
pub const PROVIDER_LABEL: &str = "Sprites";
pub const DEFAULT_API_URL: &str = "https://api.sprites.dev";
pub const SPRITES_API_VERSION_HEADER: &str = "Sprites-Api-Version";
pub const SPRITES_API_VERSION: &str = "2026-12-01";
pub const DEFAULT_OWNED_PREFIX: &str = "patterm-sb-";

/// Environment variables stripped from sandboxed harness child processes and
/// helper commands so provider tokens never leak outside the server runtime.
pub const STRIPPED_SANDBOX_ENV_VARS: &[&str] =
    &["SPRITES_TOKEN", "FLY_API_TOKEN", "PATTERM_SPRITES_TOKEN"];

// Sprites 2 non-TTY binary exec stream tags.
pub const STREAM_STDIN: u8 = 0;
pub const STREAM_STDOUT: u8 = 1;
pub const STREAM_STDERR: u8 = 2;
pub const STREAM_EXIT: u8 = 3;
pub const STREAM_STDIN_EOF: u8 = 4;

const MAX_SPRITE_NAME_LEN: usize = 63;
const STDIN_CHUNK_BYTES: usize = 256 * 1024;
pub const MAX_HTTP_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_EXEC_OUTPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_BRIDGE_LINE_BYTES: usize = 16 * 1024 * 1024;
const DELETE_VERIFY_TIMEOUT: Duration = Duration::from_secs(18);

pub trait AsyncIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncIo for T {}

pub type SpritesWsStream = tokio_tungstenite::WebSocketStream<Pin<Box<dyn AsyncIo>>>;

/// Installs the process-wide rustls ring crypto provider once.
#[expect(
    deprecated,
    reason = "workspace pins rustls ring provider rather than aws-lc"
)]
pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Removes Sprites/Fly provider token variables from a process environment list.
pub fn scrub_sandbox_env(env: &mut Vec<(String, String)>) {
    env.retain(|(key, _)| {
        !STRIPPED_SANDBOX_ENV_VARS
            .iter()
            .any(|stripped| key.eq_ignore_ascii_case(stripped))
    });
}

/// Constructs a DNS-safe Sprite name guaranteed to carry `prefix`.
pub fn make_owned_sprite_name(prefix: &str, id_suffix: &str) -> Result<String> {
    validate_owned_prefix(prefix)?;
    let max_suffix_len = MAX_SPRITE_NAME_LEN
        .checked_sub(prefix.len())
        .filter(|&n| n > 0)
        .ok_or_else(|| anyhow!("owned sprite prefix '{prefix}' leaves no room for suffix"))?;

    let mut clean = String::new();
    let mut prev_dash = false;
    for ch in id_suffix.chars() {
        if clean.len() >= max_suffix_len {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            clean.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if matches!(ch, '-' | '_' | '.' | ' ') && !clean.is_empty() && !prev_dash {
            clean.push('-');
            prev_dash = true;
        }
    }
    let clean = clean.trim_matches('-');
    if clean.is_empty() {
        bail!("sprite id suffix '{id_suffix}' contains no usable alphanumeric characters");
    }
    let candidate = format!("{prefix}{clean}");
    validate_owned_sprite_name(prefix, &candidate)?;
    Ok(candidate)
}

/// Enforces that `name` is a valid Sprite name owned by Patterm (`prefix`).
pub fn validate_owned_sprite_name(prefix: &str, name: &str) -> Result<()> {
    validate_owned_prefix(prefix)?;
    if !name.starts_with(prefix) {
        bail!("refusing operation on non-owned sprite '{name}': expected prefix '{prefix}'");
    }
    if name.len() <= prefix.len() {
        bail!("sprite name '{name}' is missing an identifier after prefix '{prefix}'");
    }
    if name.len() > MAX_SPRITE_NAME_LEN {
        bail!("sprite name '{name}' exceeds {MAX_SPRITE_NAME_LEN} characters");
    }
    let bytes = name.as_bytes();
    if !bytes
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        || !bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        bail!("sprite name '{name}' must start and end with a lowercase ASCII letter or digit");
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        bail!("sprite name '{name}' may contain only lowercase ASCII letters, digits, and '-'");
    }
    Ok(())
}

fn validate_owned_prefix(prefix: &str) -> Result<()> {
    if prefix.is_empty() {
        bail!("owned sprite prefix must be non-empty");
    }
    if prefix.len() >= MAX_SPRITE_NAME_LEN {
        bail!("owned sprite prefix '{prefix}' is too long");
    }
    if !prefix
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        bail!(
            "owned sprite prefix '{prefix}' must contain only lowercase ASCII letters, digits, and '-'"
        );
    }
    if !prefix
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        bail!("owned sprite prefix '{prefix}' must start with a lowercase ASCII letter or digit");
    }
    Ok(())
}

#[derive(Clone)]
pub struct SpritesClient {
    base_url: String,
    token: String,
    owned_prefix: String,
    http: reqwest::Client,
}

impl fmt::Debug for SpritesClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpritesClient")
            .field("base_url", &self.base_url)
            .field("owned_prefix", &self.owned_prefix)
            .field("token", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpriteRecord {
    pub name: String,
    pub id: Option<String>,
    pub status: Option<String>,
    pub url: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ExecOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl ExecOutput {
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Scoped loopback WebSocket bridge authenticating `codex app-server` with a
/// per-session capability bearer token (constant-time SHA-256 check) and
/// forwarding JSON-RPC frames over Sprites 2 `WS(S) /v1/sprites/{name}/exec`
/// running `codex exec-server --listen stdio` inside the Sprite.
///
/// When the remote `/exec` stream drops or [`Self::close`] runs, active
/// loopback connections are closed and no new connections are accepted so
/// Codex `environment/status` transitions away from `ready`.
pub struct ExecStdioBridge {
    pub local_port: u16,
    connected: Arc<AtomicBool>,
    disconnected_rx: watch::Receiver<bool>,
    shutdown_tx: watch::Sender<bool>,
    stderr_tail: Arc<Mutex<String>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl ExecStdioBridge {
    pub fn ws_url(&self) -> String {
        format!("ws://127.0.0.1:{}", self.local_port)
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

impl Drop for ExecStdioBridge {
    fn drop(&mut self) {
        self.connected.store(false, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
    }
}

impl SpritesClient {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Result<Self> {
        Self::with_owned_prefix(base_url, token, DEFAULT_OWNED_PREFIX)
    }

    pub fn with_owned_prefix(
        base_url: impl Into<String>,
        token: impl Into<String>,
        owned_prefix: impl Into<String>,
    ) -> Result<Self> {
        install_crypto_provider();
        let token = token.into();
        if token.trim().is_empty() {
            bail!("Sprites API token is empty");
        }
        let owned_prefix = owned_prefix.into();
        validate_owned_prefix(&owned_prefix)?;

        let base_url = base_url.into().trim_end_matches('/').to_owned();
        let parsed = url::Url::parse(&base_url).context("invalid Sprites API URL")?;
        if !matches!(parsed.scheme(), "http" | "https") {
            bail!("Sprites API URL must use http or https");
        }
        if parsed.host_str().is_none() {
            bail!("Sprites API URL must include a host");
        }

        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(120))
            .build()
            .context("failed to build Sprites HTTP client")?;
        Ok(Self {
            base_url,
            token,
            owned_prefix,
            http,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn owned_prefix(&self) -> &str {
        &self.owned_prefix
    }

    fn require_owned_name(&self, name: &str) -> Result<()> {
        validate_owned_sprite_name(&self.owned_prefix, name)
    }

    fn auth_header(&self) -> Result<HeaderValue> {
        HeaderValue::from_str(&format!("Bearer {}", self.token))
            .map_err(|_| anyhow!("Sprites API token contains invalid HTTP header bytes"))
    }

    fn version_header() -> HeaderValue {
        HeaderValue::from_static(SPRITES_API_VERSION)
    }

    async fn http_request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(reqwest::StatusCode, String)> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self
            .http
            .request(method, &url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header()?)
            .header(SPRITES_API_VERSION_HEADER, Self::version_header());
        if let Some(body) = body {
            let encoded = serde_json::to_string(body).context("failed to encode JSON body")?;
            req = req
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(encoded);
        }
        let mut resp = req
            .send()
            .await
            .map_err(|err| anyhow!("Sprites API request to {path} failed: {err}"))?;
        let status = resp.status();
        let mut body_bytes = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|err| anyhow!("failed to read Sprites API response for {path}: {err}"))?
        {
            if body_bytes.len().saturating_add(chunk.len()) > MAX_HTTP_RESPONSE_BYTES {
                bail!(
                    "Sprites API response for {path} exceeded {} byte cap",
                    MAX_HTTP_RESPONSE_BYTES
                );
            }
            body_bytes.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&body_bytes).into_owned();
        Ok((status, text))
    }

    /// Verifies that the configured Sprites API token is accepted.
    pub async fn verify_credentials(&self) -> Result<()> {
        let (status, text) = self
            .http_request(reqwest::Method::GET, "/v1/sprites?max_results=1", None)
            .await?;
        if !status.is_success() {
            bail!(
                "Sprites token verification failed (HTTP {}): {}",
                status.as_u16(),
                summarize_error(&text)
            );
        }
        Ok(())
    }

    /// Lists only Sprites whose names start with this client's `owned_prefix`.
    pub async fn list_owned_sprites(&self) -> Result<Vec<SpriteRecord>> {
        let mut records = Vec::new();
        let mut continuation: Option<String> = None;

        for _page in 0..50usize {
            let mut path = format!(
                "/v1/sprites?prefix={}&max_results=100",
                encode_segment(&self.owned_prefix)
            );
            if let Some(token) = &continuation {
                path.push_str("&continuation_token=");
                path.push_str(&encode_segment(token));
            }
            let (status, text) = self.http_request(reqwest::Method::GET, &path, None).await?;
            if !status.is_success() {
                bail!(
                    "list_owned_sprites failed (HTTP {}): {}",
                    status.as_u16(),
                    summarize_error(&text)
                );
            }
            let parsed: Value = serde_json::from_str(text.trim())
                .context("failed to parse list_owned_sprites response JSON")?;
            let items = parsed
                .as_array()
                .or_else(|| parsed.get("sprites").and_then(Value::as_array))
                .or_else(|| parsed.get("items").and_then(Value::as_array))
                .or_else(|| parsed.get("data").and_then(Value::as_array));
            if let Some(arr) = items {
                for item in arr {
                    if let Some(name) = item.get("name").and_then(Value::as_str)
                        && name.starts_with(&self.owned_prefix)
                    {
                        records.push(extract_sprite_record(name, item));
                    }
                }
            }
            let next = parsed
                .get("next_continuation_token")
                .or_else(|| parsed.get("continuation_token"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let has_more = parsed
                .get("has_more")
                .and_then(Value::as_bool)
                .unwrap_or(next.is_some());
            if has_more && let Some(tok) = next {
                continuation = Some(tok);
            } else {
                break;
            }
        }
        Ok(records)
    }

    pub async fn create_sprite(
        &self,
        name: &str,
        labels: &[String],
        config: Option<Value>,
    ) -> Result<SpriteRecord> {
        self.require_owned_name(name)?;
        let mut body = json!({
            "name": name,
            "labels": labels,
            "start": true,
        });
        if let Some(cfg) = config {
            body["config"] = cfg;
        }
        let (status, text) = self
            .http_request(reqwest::Method::POST, "/v1/sprites", Some(&body))
            .await?;
        if !status.is_success() {
            bail!(
                "create_sprite('{name}') failed (HTTP {}): {}",
                status.as_u16(),
                summarize_error(&text)
            );
        }
        parse_sprite_record(name, &text)
    }

    /// Fetches a Sprite's current record for reconnect or liveness verification.
    /// Returns `Ok(None)` strictly when the API responds with HTTP 404.
    pub async fn get_sprite(&self, name: &str) -> Result<Option<SpriteRecord>> {
        let encoded = encode_segment(name);
        let (status, text) = self
            .http_request(
                reqwest::Method::GET,
                &format!("/v1/sprites/{encoded}"),
                None,
            )
            .await?;
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            bail!(
                "get_sprite('{name}') failed (HTTP {}): {}",
                status.as_u16(),
                summarize_error(&text)
            );
        }
        Ok(Some(parse_sprite_record(name, &text)?))
    }

    /// Deletes an owned Sprite and returns `Ok(())` ONLY after `GET
    /// /v1/sprites/{name}` confirms HTTP 404.
    pub async fn delete_sprite(&self, name: &str) -> Result<()> {
        self.require_owned_name(name)?;
        let encoded = encode_segment(name);
        let (status, text) = self
            .http_request(
                reqwest::Method::DELETE,
                &format!("/v1/sprites/{encoded}"),
                None,
            )
            .await?;
        if status != reqwest::StatusCode::NOT_FOUND && !status.is_success() {
            bail!(
                "delete_sprite('{name}') failed (HTTP {}): {}",
                status.as_u16(),
                summarize_error(&text)
            );
        }

        // Always confirm deletion with `GET /v1/sprites/{name}` returning 404.
        tokio::time::timeout(DELETE_VERIFY_TIMEOUT, async {
            let mut delay = Duration::from_millis(150);
            loop {
                if self.get_sprite(name).await?.is_none() {
                    return Ok(());
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_millis(650));
            }
        })
        .await
        .map_err(|_| anyhow!("timed out verifying 404 deletion for sprite '{name}'"))?
    }

    pub async fn exec(
        &self,
        name: &str,
        argv: &[String],
        cwd: Option<&str>,
        env: &[(String, String)],
        stdin: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<ExecOutput> {
        self.require_owned_name(name)?;
        let path_and_query = self.build_exec_path_and_query(name, argv, cwd, env)?;
        let stdin_owned = stdin.map(|bytes| bytes.to_vec());
        self.exec_streaming_inner(&path_and_query, ExecStdin::Bytes(stdin_owned), timeout)
            .await
    }

    /// Executes a command inside a Sprite while streaming `stdin_file` in
    /// bounded chunks (`STDIN_CHUNK_BYTES`) so large uploads (such as Git
    /// bundles or helper binaries) use constant memory on small hosts.
    #[allow(clippy::too_many_arguments)]
    pub async fn exec_with_stdin_file(
        &self,
        name: &str,
        argv: &[String],
        cwd: Option<&str>,
        env: &[(String, String)],
        stdin_file: &std::path::Path,
        max_stdin_bytes: u64,
        timeout: Duration,
    ) -> Result<ExecOutput> {
        self.require_owned_name(name)?;
        let meta = std::fs::metadata(stdin_file)
            .with_context(|| format!("failed to stat {}", stdin_file.display()))?;
        if meta.len() > max_stdin_bytes {
            bail!(
                "upload file '{}' exceeds {} byte limit ({} bytes)",
                stdin_file.display(),
                max_stdin_bytes,
                meta.len()
            );
        }
        let path_and_query = self.build_exec_path_and_query(name, argv, cwd, env)?;
        self.exec_streaming_inner(
            &path_and_query,
            ExecStdin::File {
                path: stdin_file.to_path_buf(),
                max_bytes: max_stdin_bytes,
            },
            timeout,
        )
        .await
    }

    async fn exec_streaming_inner(
        &self,
        path_and_query: &str,
        stdin: ExecStdin,
        timeout: Duration,
    ) -> Result<ExecOutput> {
        let run = async {
            let ws = self.ws_connect(path_and_query).await?;
            let (mut sink, mut stream) = ws.split();

            let writer: tokio::task::JoinHandle<Result<()>> = tokio::spawn(async move {
                match stdin {
                    ExecStdin::Bytes(Some(bytes)) => {
                        for chunk in bytes.chunks(STDIN_CHUNK_BYTES) {
                            let mut frame = Vec::with_capacity(1 + chunk.len());
                            frame.push(STREAM_STDIN);
                            frame.extend_from_slice(chunk);
                            if sink.send(Message::Binary(frame.into())).await.is_err() {
                                return Ok(());
                            }
                        }
                    }
                    ExecStdin::Bytes(None) => {}
                    ExecStdin::File { path, max_bytes } => {
                        use tokio::io::AsyncReadExt as _;
                        let mut file = tokio::fs::File::open(&path)
                            .await
                            .with_context(|| format!("failed to open {}", path.display()))?;
                        let mut buf = vec![0u8; STDIN_CHUNK_BYTES];
                        let mut sent: u64 = 0;
                        loop {
                            let n = file
                                .read(&mut buf)
                                .await
                                .with_context(|| format!("failed to read {}", path.display()))?;
                            if n == 0 {
                                break;
                            }
                            sent = sent.saturating_add(n as u64);
                            if sent > max_bytes {
                                let _ = sink.close().await;
                                bail!(
                                    "upload file '{}' grew past {} byte limit during streaming",
                                    path.display(),
                                    max_bytes
                                );
                            }
                            let mut frame = Vec::with_capacity(1 + n);
                            frame.push(STREAM_STDIN);
                            frame.extend_from_slice(&buf[..n]);
                            if sink.send(Message::Binary(frame.into())).await.is_err() {
                                return Ok(());
                            }
                        }
                    }
                }
                let _ = sink
                    .send(Message::Binary(vec![STREAM_STDIN_EOF].into()))
                    .await;
                Ok(())
            });

            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let mut total_bytes = 0usize;
            let mut exit_code: Option<i32> = None;

            while let Some(frame) = stream.next().await {
                let message = frame.context("Sprites exec WebSocket error")?;
                match message {
                    Message::Binary(data) if !data.is_empty() => {
                        let tag = data[0];
                        let payload = &data[1..];
                        match tag {
                            STREAM_STDOUT | STREAM_STDERR => {
                                total_bytes = total_bytes.saturating_add(payload.len());
                                if total_bytes > MAX_EXEC_OUTPUT_BYTES {
                                    writer.abort();
                                    bail!("Sprites exec output exceeded 32 MiB limit");
                                }
                                if tag == STREAM_STDOUT {
                                    stdout.extend_from_slice(payload);
                                } else {
                                    stderr.extend_from_slice(payload);
                                }
                            }
                            STREAM_EXIT => {
                                exit_code = Some(payload.first().copied().map_or(0, i32::from));
                                break;
                            }
                            _ => {}
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            if writer.is_finished() {
                if let Ok(Err(err)) = writer.await {
                    return Err(err);
                }
            } else {
                writer.abort();
            }
            let Some(code) = exit_code else {
                bail!("Sprites exec WebSocket closed before EXIT frame");
            };
            Ok(ExecOutput {
                exit_code: code,
                stdout,
                stderr,
            })
        };
        tokio::time::timeout(timeout, run)
            .await
            .map_err(|_| anyhow!("Sprites exec timed out after {}s", timeout.as_secs()))?
    }

    /// Opens a raw Sprites 2 `WS(S) /v1/sprites/{name}/exec` stream for
    /// long-lived bidirectional stdio protocols (such as `patterm-ws-daemon`).
    pub async fn open_exec_stream(
        &self,
        name: &str,
        argv: &[String],
        cwd: Option<&str>,
        env: &[(String, String)],
    ) -> Result<SpritesWsStream> {
        self.require_owned_name(name)?;
        let path_and_query = self.build_exec_path_and_query(name, argv, cwd, env)?;
        self.ws_connect(&path_and_query).await
    }

    /// Starts a scoped loopback WebSocket listener on `127.0.0.1:0` requiring
    /// `Authorization: Bearer <capability_token>` (constant-time SHA-256 check)
    /// and bridging authorized connections to `codex exec-server --listen stdio`
    /// inside the Sprite.
    pub async fn open_codex_exec_bridge(
        &self,
        sprite_name: &str,
        remote_codex_bin: &str,
        remote_dir: &str,
        capability_token: &str,
    ) -> Result<ExecStdioBridge> {
        self.require_owned_name(sprite_name)?;
        if capability_token.trim().is_empty() {
            bail!("Codex bridge capability token must be non-empty");
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("failed to bind loopback Codex exec-server bridge")?;
        let local_port = listener
            .local_addr()
            .context("failed to read Codex bridge local address")?
            .port();

        let expected_sha256: [u8; 32] = Sha256::digest(capability_token.as_bytes()).into();
        let connected = Arc::new(AtomicBool::new(true));
        let (disconnected_tx, disconnected_rx) = watch::channel(false);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let stderr_tail = Arc::new(Mutex::new(String::new()));

        let client = self.clone();
        let sprite_name = sprite_name.to_owned();
        let remote_codex_bin = remote_codex_bin.to_owned();
        let remote_dir = remote_dir.to_owned();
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
                        let client = client.clone();
                        let sprite_name = sprite_name.clone();
                        let remote_codex_bin = remote_codex_bin.clone();
                        let remote_dir = remote_dir.clone();
                        let mut conn_shutdown = shutdown_rx.clone();
                        let connected_flag = Arc::clone(&connected_for_task);
                        let disconnect_signal = disconnected_tx_for_task.clone();
                        let shutdown_signal = shutdown_tx_for_task.clone();
                        let stderr_slot = Arc::clone(&stderr_tail_for_task);

                        let handle = tokio::spawn(async move {
                            let outcome = bridge_ws_to_exec_stdio(
                                socket,
                                expected_sha256,
                                &client,
                                &sprite_name,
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

        Ok(ExecStdioBridge {
            local_port,
            connected,
            disconnected_rx,
            shutdown_tx,
            stderr_tail,
            task: Some(task),
        })
    }

    fn build_exec_path_and_query(
        &self,
        name: &str,
        argv: &[String],
        cwd: Option<&str>,
        env: &[(String, String)],
    ) -> Result<String> {
        let Some(program) = argv.first() else {
            bail!("exec command argv is empty");
        };
        let mut ws_url = url::Url::parse(&format!(
            "{}/v1/sprites/{}/exec",
            self.base_url,
            encode_segment(name)
        ))
        .context("invalid exec URL")?;
        {
            let mut pairs = ws_url.query_pairs_mut();
            for arg in argv {
                pairs.append_pair("cmd", arg);
            }
            pairs.append_pair("path", program);
            pairs.append_pair("stdin", "true");
            if let Some(dir) = cwd {
                pairs.append_pair("dir", dir);
            }
            for (k, v) in env {
                pairs.append_pair("env", &format!("{k}={v}"));
            }
        }
        Ok(match ws_url.query() {
            Some(q) => format!("{}?{q}", ws_url.path()),
            None => ws_url.path().to_owned(),
        })
    }

    async fn ws_connect(
        &self,
        path_and_query: &str,
    ) -> Result<tokio_tungstenite::WebSocketStream<Pin<Box<dyn AsyncIo>>>> {
        let parsed = url::Url::parse(&self.base_url).context("invalid Sprites API base URL")?;
        let secure = parsed.scheme() == "https";
        let host = parsed
            .host_str()
            .ok_or_else(|| anyhow!("Sprites API URL has no host"))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        let port = parsed
            .port_or_known_default()
            .unwrap_or(if secure { 443 } else { 80 });
        let ws_scheme = if secure { "wss" } else { "ws" };
        let authority = match parsed.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.clone(),
        };
        let ws_url = format!("{ws_scheme}://{authority}{path_and_query}");
        let mut request = ws_url
            .into_client_request()
            .map_err(|err| anyhow!("failed to construct WebSocket request: {err}"))?;
        request
            .headers_mut()
            .insert(reqwest::header::AUTHORIZATION, self.auth_header()?);
        request
            .headers_mut()
            .insert(SPRITES_API_VERSION_HEADER, Self::version_header());

        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .with_context(|| format!("failed to connect TCP to {host}:{port}"))?;
        let _ = tcp.set_nodelay(true);
        let stream: Pin<Box<dyn AsyncIo>> = if secure {
            use rustls_platform_verifier::ConfigVerifierExt as _;
            let config = rustls::ClientConfig::with_platform_verifier()
                .map_err(|err| anyhow!("failed to initialize TLS verifier: {err}"))?;
            let server_name = rustls::pki_types::ServerName::try_from(host.clone())
                .map_err(|err| anyhow!("invalid TLS server name '{host}': {err}"))?;
            let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
                .connect(server_name, tcp)
                .await
                .with_context(|| format!("TLS handshake to {host}:{port} failed"))?;
            Box::pin(tls)
        } else {
            Box::pin(tcp)
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_WS_FRAME_BYTES))
            .max_frame_size(Some(MAX_WS_FRAME_BYTES));
        let (ws, _) = tokio_tungstenite::client_async_with_config(request, stream, Some(config))
            .await
            .map_err(|err| anyhow!("Sprites WebSocket handshake failed: {err}"))?;
        Ok(ws)
    }
}

enum ExecStdin {
    Bytes(Option<Vec<u8>>),
    File {
        path: std::path::PathBuf,
        max_bytes: u64,
    },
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
    client: &SpritesClient,
    sprite_name: &str,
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
    let Ok(path_and_query) =
        client.build_exec_path_and_query(sprite_name, &argv, Some(remote_dir), &[])
    else {
        return BridgeExit::RemoteDisconnected;
    };
    let remote_ws = match client.ws_connect(&path_and_query).await {
        Ok(ws) => ws,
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
    let (mut remote_sink, mut remote_stream) = remote_ws.split();
    let mut stdout_buf = Vec::<u8>::new();

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let _ = remote_sink.send(Message::Binary(vec![STREAM_STDIN_EOF].into())).await;
                    let _ = remote_sink.close().await;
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
                        for chunk in bytes.chunks(STDIN_CHUNK_BYTES) {
                            let mut frame = Vec::with_capacity(1 + chunk.len());
                            frame.push(STREAM_STDIN);
                            frame.extend_from_slice(chunk);
                            if remote_sink.send(Message::Binary(frame.into())).await.is_err() {
                                let _ = local_sink.close().await;
                                return BridgeExit::RemoteDisconnected;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = local_sink.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                        let _ = remote_sink.send(Message::Binary(vec![STREAM_STDIN_EOF].into())).await;
                        let _ = remote_sink.close().await;
                        return BridgeExit::LocalClosedOrUnauthorized;
                    }
                    _ => {}
                }
            }
            remote_msg = remote_stream.next() => {
                match remote_msg {
                    Some(Ok(Message::Binary(data))) if !data.is_empty() => {
                        let tag = data[0];
                        let payload = &data[1..];
                        match tag {
                            STREAM_STDOUT => {
                                stdout_buf.extend_from_slice(payload);
                                if stdout_buf.len() > MAX_BRIDGE_LINE_BYTES {
                                    let _ = local_sink.close().await;
                                    let _ = remote_sink.close().await;
                                    return BridgeExit::RemoteDisconnected;
                                }
                                while let Some(pos) = stdout_buf.iter().position(|&b| b == b'\n') {
                                    let mut line: Vec<u8> = stdout_buf.drain(..=pos).collect();
                                    line.pop(); // remove '\n'
                                    if line.last() == Some(&b'\r') {
                                        line.pop();
                                    }
                                    if line.is_empty() {
                                        continue;
                                    }
                                    if let Ok(text) = String::from_utf8(line)
                                        && local_sink.send(Message::Text(text.into())).await.is_err()
                                    {
                                        let _ = remote_sink.send(Message::Binary(vec![STREAM_STDIN_EOF].into())).await;
                                        let _ = remote_sink.close().await;
                                        return BridgeExit::LocalClosedOrUnauthorized;
                                    }
                                }
                            }
                            STREAM_STDERR => {
                                let chunk = String::from_utf8_lossy(payload);
                                append_stderr_tail(stderr_tail, &chunk);
                            }
                            STREAM_EXIT => {
                                let _ = local_sink.close().await;
                                return BridgeExit::RemoteDisconnected;
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = remote_sink.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                        let _ = local_sink.close().await;
                        return BridgeExit::RemoteDisconnected;
                    }
                    _ => {}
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

fn encode_segment(value: &str) -> String {
    utf8_percent_encode(value, NON_ALPHANUMERIC).to_string()
}

fn summarize_error(text: &str) -> String {
    let trimmed = text.trim();
    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
        && let Some(msg) = parsed
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| parsed.get("message").and_then(Value::as_str))
    {
        return msg.to_owned();
    }
    let truncated: String = trimmed.chars().take(400).collect();
    if truncated.is_empty() {
        "empty response body".to_owned()
    } else {
        truncated
    }
}

fn parse_ndjson_events(text: &str, context_label: &str) -> Result<Vec<Value>> {
    let mut events = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) == Some("error") {
            let msg = value
                .get("error")
                .or_else(|| value.get("message"))
                .or_else(|| value.get("data"))
                .map(Value::to_string)
                .unwrap_or_else(|| "unknown error".to_owned());
            bail!("Sprites {context_label} error: {msg}");
        }
        events.push(value);
    }
    Ok(events)
}

fn parse_sprite_record(fallback_name: &str, text: &str) -> Result<SpriteRecord> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(SpriteRecord {
            name: fallback_name.to_owned(),
            id: None,
            status: None,
            url: None,
        });
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return Ok(extract_sprite_record(
            fallback_name,
            value.get("sprite").unwrap_or(&value),
        ));
    }
    let events = parse_ndjson_events(trimmed, "sprite operation")?;
    for value in events.iter().rev() {
        if let Some(obj) = value.get("sprite").or_else(|| value.get("data"))
            && obj.is_object()
        {
            return Ok(extract_sprite_record(fallback_name, obj));
        }
        if value.get("name").is_some() || value.get("id").is_some() {
            return Ok(extract_sprite_record(fallback_name, value));
        }
    }
    Ok(SpriteRecord {
        name: fallback_name.to_owned(),
        id: None,
        status: None,
        url: None,
    })
}

fn extract_sprite_record(fallback_name: &str, value: &Value) -> SpriteRecord {
    SpriteRecord {
        name: value
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(fallback_name)
            .to_owned(),
        id: value.get("id").and_then(Value::as_str).map(str::to_owned),
        status: value
            .get("status")
            .and_then(Value::as_str)
            .map(str::to_owned),
        url: value.get("url").and_then(Value::as_str).map(str::to_owned),
    }
}
