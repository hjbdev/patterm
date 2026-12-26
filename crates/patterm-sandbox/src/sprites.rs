//! Direct Fly.io Sprites 2 [`SandboxDriver`] implementation
//! (`Sprites-Api-Version: 2026-12-01`) covering ONLY lifecycle, reconnect,
//! streamed exec/file transfer, and verified 404 destruction.
//!
//! Uses only Sprites 2 `2026-12-01` routes:
//! - `GET /v1/sprites`
//! - `POST /v1/sprites`
//! - `GET /v1/sprites/{name}`
//! - `DELETE /v1/sprites/{name}`
//! - `WS(S) /v1/sprites/{name}/exec` (non-TTY binary stream protocol)

use std::fmt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::driver::{BoxFuture, validate_owned_prefix};
pub use crate::driver::{
    ExecOutput, ExecStreamEvent, MAX_EXEC_OUTPUT_BYTES, STRIPPED_SANDBOX_ENV_VARS, SandboxDriver,
    SandboxExecStream, SandboxInstance, make_owned_instance_name as make_owned_sprite_name,
    scrub_sandbox_env, validate_owned_instance_name as validate_owned_sprite_name,
};

/// Product-facing provider label.
pub const PROVIDER_LABEL: &str = "Sprites";
pub const DEFAULT_API_URL: &str = "https://api.sprites.dev";
pub const SPRITES_API_VERSION_HEADER: &str = "Sprites-Api-Version";
pub const SPRITES_API_VERSION: &str = "2026-12-01";
pub const DEFAULT_OWNED_PREFIX: &str = "patterm-sb-";

// Sprites 2 non-TTY binary exec stream tags.
pub const STREAM_STDIN: u8 = 0;
pub const STREAM_STDOUT: u8 = 1;
pub const STREAM_STDERR: u8 = 2;
pub const STREAM_EXIT: u8 = 3;
pub const STREAM_STDIN_EOF: u8 = 4;

const STDIN_CHUNK_BYTES: usize = 256 * 1024;
pub const MAX_HTTP_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;
const DELETE_VERIFY_TIMEOUT: Duration = Duration::from_secs(18);

/// Backward-compatible alias for [`SandboxInstance`].
pub type SpriteRecord = SandboxInstance;

/// Backward-compatible alias for [`SpritesDriver`].
pub type SpritesClient = SpritesDriver;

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

/// Fly.io Sprites 2 implementation of [`SandboxDriver`].
#[derive(Clone)]
pub struct SpritesDriver {
    base_url: String,
    token: String,
    owned_prefix: String,
    http: reqwest::Client,
}

impl fmt::Debug for SpritesDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpritesDriver")
            .field("base_url", &self.base_url)
            .field("owned_prefix", &self.owned_prefix)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl SpritesDriver {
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

    pub fn into_arc(self) -> Arc<dyn SandboxDriver> {
        Arc::new(self)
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

    /// Lists only Sprites whose names start with this driver's `owned_prefix`.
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
        stdin_file: &Path,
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

    /// Opens a raw Sprites 2 `WS(S) /v1/sprites/{name}/exec` stream.
    pub async fn open_raw_exec_stream(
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

    /// Opens a provider-independent [`SandboxExecStream`] backed by Sprites 2
    /// `WS(S) /v1/sprites/{name}/exec`.
    pub async fn open_exec_stream(
        &self,
        name: &str,
        argv: &[String],
        cwd: Option<&str>,
        env: &[(String, String)],
    ) -> Result<Box<dyn SandboxExecStream>> {
        let ws = self.open_raw_exec_stream(name, argv, cwd, env).await?;
        Ok(Box::new(SpritesExecStream { ws }))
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

    async fn ws_connect(&self, path_and_query: &str) -> Result<SpritesWsStream> {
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

impl SandboxDriver for SpritesDriver {
    fn provider_label(&self) -> &str {
        PROVIDER_LABEL
    }

    fn owned_prefix(&self) -> &str {
        &self.owned_prefix
    }

    fn verify_credentials(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(SpritesDriver::verify_credentials(self))
    }

    fn create_instance<'a>(
        &'a self,
        name: &'a str,
        labels: &'a [String],
        config: Option<Value>,
    ) -> BoxFuture<'a, Result<SandboxInstance>> {
        Box::pin(SpritesDriver::create_sprite(self, name, labels, config))
    }

    fn get_instance<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<SandboxInstance>>> {
        Box::pin(SpritesDriver::get_sprite(self, name))
    }

    fn list_owned_instances(&self) -> BoxFuture<'_, Result<Vec<SandboxInstance>>> {
        Box::pin(SpritesDriver::list_owned_sprites(self))
    }

    fn delete_instance<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(SpritesDriver::delete_sprite(self, name))
    }

    fn exec<'a>(
        &'a self,
        name: &'a str,
        argv: &'a [String],
        cwd: Option<&'a str>,
        env: &'a [(String, String)],
        stdin: Option<&'a [u8]>,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<ExecOutput>> {
        Box::pin(SpritesDriver::exec(
            self, name, argv, cwd, env, stdin, timeout,
        ))
    }

    fn exec_with_stdin_file<'a>(
        &'a self,
        name: &'a str,
        argv: &'a [String],
        cwd: Option<&'a str>,
        env: &'a [(String, String)],
        stdin_file: &'a Path,
        max_stdin_bytes: u64,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<ExecOutput>> {
        Box::pin(SpritesDriver::exec_with_stdin_file(
            self,
            name,
            argv,
            cwd,
            env,
            stdin_file,
            max_stdin_bytes,
            timeout,
        ))
    }

    fn open_exec_stream<'a>(
        &'a self,
        name: &'a str,
        argv: &'a [String],
        cwd: Option<&'a str>,
        env: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Box<dyn SandboxExecStream>>> {
        Box::pin(SpritesDriver::open_exec_stream(self, name, argv, cwd, env))
    }
}

struct SpritesExecStream {
    ws: SpritesWsStream,
}

impl SandboxExecStream for SpritesExecStream {
    fn send_stdin<'a>(&'a mut self, bytes: &'a [u8]) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            for chunk in bytes.chunks(STDIN_CHUNK_BYTES) {
                let mut frame = Vec::with_capacity(1 + chunk.len());
                frame.push(STREAM_STDIN);
                frame.extend_from_slice(chunk);
                self.ws
                    .send(Message::Binary(frame.into()))
                    .await
                    .context("Sprites exec stream stdin write failed")?;
            }
            Ok(())
        })
    }

    fn send_stdin_eof(&mut self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            self.ws
                .send(Message::Binary(vec![STREAM_STDIN_EOF].into()))
                .await
                .context("Sprites exec stream stdin EOF write failed")
        })
    }

    fn recv(&mut self) -> BoxFuture<'_, Option<Result<ExecStreamEvent>>> {
        Box::pin(async move {
            loop {
                match self.ws.next().await {
                    Some(Ok(Message::Binary(data))) if !data.is_empty() => {
                        let tag = data[0];
                        let payload = &data[1..];
                        match tag {
                            STREAM_STDOUT => {
                                return Some(Ok(ExecStreamEvent::Stdout(payload.to_vec())));
                            }
                            STREAM_STDERR => {
                                return Some(Ok(ExecStreamEvent::Stderr(payload.to_vec())));
                            }
                            STREAM_EXIT => {
                                let code = payload.first().copied().map_or(0, i32::from);
                                return Some(Ok(ExecStreamEvent::Exit(code)));
                            }
                            _ => continue,
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = self.ws.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => return None,
                    Some(Err(err)) => {
                        return Some(Err(anyhow!("Sprites exec stream error: {err}")));
                    }
                    _ => continue,
                }
            }
        })
    }

    fn close(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = self.ws.close(None).await;
        })
    }
}

enum ExecStdin {
    Bytes(Option<Vec<u8>>),
    File { path: PathBuf, max_bytes: u64 },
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
