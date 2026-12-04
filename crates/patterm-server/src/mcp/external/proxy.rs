//! A loopback HTTP proxy to the user's external MCP servers.
//!
//! Codex merges its native HTTP entries with launch overrides, so an entry
//! keeps its name and HTTP transport and points here instead; Patterm, not
//! the harness, then authenticates upstream. A harness gets a signed header
//! from the `mcp-proxy-headers` helper naming the server and its identity;
//! the proxy checks it, looks the server up through [`Upstream`] and relays
//! the request, streaming the response.
//!
//! The port and signing secret live in `mcp-proxy.json` in the data
//! directory, in the TypeScript server's shape, so agents that were running
//! reconnect after a restart.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::StreamExt as _;
use hmac::{Hmac, Mac};
use laravel::context::Context;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use subtle::ConstantTimeEq as _;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The state file's name in the data directory.
pub const STATE_FILE: &str = "mcp-proxy.json";
/// The header carrying the signed route.
pub const AUTHORIZATION_HEADER: &str = "X-Patterm-Mcp-Authorization";
/// The largest request body forwarded.
const MAX_BODY: usize = 8 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Request headers passed upstream when Patterm's own don't set them.
const FORWARDED_REQUEST: [&str; 5] = [
    "accept",
    "content-type",
    "mcp-session-id",
    "mcp-protocol-version",
    "last-event-id",
];
/// Response headers passed back.
const FORWARDED_RESPONSE: [&str; 4] = [
    "content-type",
    "mcp-session-id",
    "mcp-protocol-version",
    "cache-control",
];
const AUTH_FAILED: &str = "MCP authentication failed. Check this server in Patterm MCP settings.";
const UNREACHABLE: &str =
    "Patterm could not connect to this MCP server. Check Patterm MCP settings.";
/// A server's URL on the proxy at `base`, encoded as the route check
/// expects.
pub fn route(base: &str, server_id: &str) -> String {
    format!("{base}/{}", utf8_percent_encode(server_id, COMPONENT))
}

/// `encodeURIComponent`'s unescaped characters, for the route check.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Where one external server is and the headers that authenticate to it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

impl Endpoint {
    fn authorization(&self) -> Option<&str> {
        self.headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .map(|(_, value)| value.as_str())
    }

    fn has(&self, name: &str) -> bool {
        self.headers
            .iter()
            .any(|(existing, _)| existing.eq_ignore_ascii_case(name))
    }
}

/// How the proxy finds servers. The registry and the refresh coordinator
/// implement it.
#[async_trait]
pub trait Upstream: Send + Sync + 'static {
    /// Refuses an agent that may not use the server, before the proxy
    /// signs a header for it. Called within the helper's 10 seconds, so it
    /// shouldn't wait for sign-in.
    async fn authorize(&self, server_id: &str, identity: &str) -> Result<(), String>;

    /// The server's URL and current headers for this agent. `rejected` is a
    /// bearer the server just refused (without its `Bearer ` prefix), so a
    /// fresh one comes back if there is one.
    async fn endpoint(
        &self,
        server_id: &str,
        identity: &str,
        rejected: Option<&str>,
    ) -> Result<Endpoint, String>;
}

#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    #[error("reading {}: {source}", path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{} isn't valid JSON: {source}", path.display())]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("listening on 127.0.0.1:{port}: {source}")]
    Bind { port: u16, source: std::io::Error },
    #[error("writing {}: {source}", path.display())]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("the MCP proxy's HTTP client: {0}")]
    Client(#[from] reqwest::Error),
}

/// The running proxy. Dropping it doesn't stop it; call [`stop`].
///
/// [`stop`]: McpHttpProxy::stop
pub struct McpHttpProxy {
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
    server: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

struct Shared {
    port: u16,
    secret: String,
    upstream: Arc<dyn Upstream>,
    client: reqwest::Client,
    /// The application's context, so [`Upstream`] can use `laravel::db`.
    context: Option<Context>,
    stopped: watch::Receiver<bool>,
}

/// The state file, as the TypeScript server wrote it.
#[derive(Serialize)]
struct StateFile<'a> {
    port: u16,
    secret: &'a str,
}

#[derive(Serialize, Deserialize)]
struct Route {
    server: String,
    identity: String,
}

impl McpHttpProxy {
    /// Listens on 127.0.0.1, on the port in `state_path` when it holds one,
    /// and saves the port and secret there, readable only by this user.
    /// Call it in the application's context, which requests run in.
    pub async fn start(state_path: &Path, upstream: Arc<dyn Upstream>) -> Result<Self, ProxyError> {
        let (port, secret) = read_state(state_path)?;
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|source| ProxyError::Bind { port, source })?;
        let port = listener
            .local_addr()
            .map_err(|source| ProxyError::Bind { port, source })?
            .port();
        write_state(state_path, port, &secret)?;
        patterm_mcp_client::ensure_crypto();
        let client = reqwest::Client::builder()
            // A redirect could send credentials elsewhere; it's refused below.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .build()?;
        let (stop, stopped) = watch::channel(false);
        let shared = Arc::new(Shared {
            port,
            secret,
            upstream,
            client,
            context: Context::current(),
            stopped: stopped.clone(),
        });
        let router = axum::Router::new()
            .fallback(handle)
            .with_state(Arc::clone(&shared));
        let mut shutdown = stopped;
        let serving = async move {
            let serve = axum::serve(listener, router).with_graceful_shutdown(async move {
                let _ = shutdown.wait_for(|stop| *stop).await;
            });
            if let Err(error) = serve.await {
                tracing::warn!(%error, "the MCP proxy stopped");
            }
        };
        // In Laravel's context, as CONVENTIONS asks of extra listeners; each
        // request also runs in it (see `handle`).
        let server = match shared.context.clone() {
            Some(context) => tokio::spawn(context.scope(serving)),
            None => tokio::spawn(serving),
        };
        Ok(Self {
            shared,
            stop,
            server: tokio::sync::Mutex::new(Some(server)),
        })
    }

    /// The proxy's base URL. A server's entry is this plus `/` and its
    /// encoded ID.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.shared.port)
    }

    /// The URL a harness entry for `server_id` points at.
    pub fn server_url(&self, server_id: &str) -> String {
        route(&self.url(), server_id)
    }

    /// The headers for the `mcp-proxy-headers` helper: a route to
    /// `server_id` for `identity`, signed with the proxy's secret, after
    /// [`Upstream::authorize`] allows it. An OpenCode bridge has no agent
    /// identity, so it can't use the proxy.
    pub async fn proxy_headers(
        &self,
        server_id: &str,
        identity: &str,
    ) -> Result<BTreeMap<String, String>, String> {
        if identity.is_empty() {
            return Err("Proxy requires an agent identity".to_owned());
        }
        self.shared.upstream.authorize(server_id, identity).await?;
        let route = Route {
            server: server_id.to_owned(),
            identity: identity.to_owned(),
        };
        // Serialising two strings can't fail.
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&route).unwrap_or_default());
        let signature = self.shared.sign(&payload);
        Ok(BTreeMap::from([(
            AUTHORIZATION_HEADER.to_owned(),
            format!("Bearer {payload}.{signature}"),
        )]))
    }

    /// Stops listening and ends every request and stream in progress.
    pub async fn stop(&self) {
        self.stop.send_replace(true);
        if let Some(server) = self.server.lock().await.take() {
            let _ = server.await;
        }
    }
}

/// The saved port (0 for any) and secret, or a new secret. A file that
/// isn't JSON is an error, as it was in TypeScript; fields that don't fit
/// are replaced.
fn read_state(path: &Path) -> Result<(u16, String), ProxyError> {
    let state: Value = match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|source| ProxyError::Parse {
            path: path.to_owned(),
            source,
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(source) => {
            return Err(ProxyError::Read {
                path: path.to_owned(),
                source,
            });
        }
    };
    let port = state
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok())
        .unwrap_or(0);
    let secret = state
        .get("secret")
        .and_then(Value::as_str)
        .filter(|secret| {
            secret.len() == 64
                && secret
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .map_or_else(new_secret, str::to_owned);
    Ok((port, secret))
}

fn new_secret() -> String {
    use std::fmt::Write as _;
    let bytes: [u8; 32] = rand::random();
    bytes
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Writes the state beside its final path and renames it in, so a crash
/// leaves the old file or the new one.
fn write_state(path: &Path, port: u16, secret: &str) -> Result<(), ProxyError> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let failed = |source| ProxyError::Write {
        path: path.to_owned(),
        source,
    };
    let text = serde_json::to_vec(&StateFile { port, secret }).unwrap_or_default();
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(failed)?;
    // An older file may have been created with wider permissions.
    std::fs::set_permissions(
        &temporary,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .map_err(failed)?;
    file.write_all(&text)
        .and_then(|()| file.sync_all())
        .map_err(failed)?;
    std::fs::rename(&temporary, path).map_err(failed)
}

impl Shared {
    fn sign(&self, payload: &str) -> String {
        // The key is the hex text itself, as Node's createHmac took it.
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(self.secret.as_bytes()) else {
            unreachable!("HMAC takes a key of any length");
        };
        mac.update(payload.as_bytes());
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    }

    /// The route a signed credential names, if its signature holds.
    fn verify(&self, credential: Option<&HeaderValue>) -> Result<(String, String), Response> {
        let token = credential
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .and_then(|token| token.split_once('.'))
            .filter(|(payload, signature)| token_part(payload) && token_part(signature));
        let Some((payload, signature)) = token else {
            return Err(fail(
                StatusCode::UNAUTHORIZED,
                "Patterm proxy authentication required",
            ));
        };
        let expected = self.sign(payload);
        if expected.len() != signature.len()
            || !bool::from(expected.as_bytes().ct_eq(signature.as_bytes()))
        {
            return Err(fail(StatusCode::UNAUTHORIZED, "Invalid proxy credentials"));
        }
        let route = URL_SAFE_NO_PAD
            .decode(payload)
            .ok()
            .and_then(|json| serde_json::from_slice::<Value>(&json).ok());
        let Some(route) = route else {
            return Err(fail(StatusCode::BAD_GATEWAY, UNREACHABLE));
        };
        match (route.get("server"), route.get("identity")) {
            (Some(Value::String(server)), Some(Value::String(identity))) => {
                Ok((server.clone(), identity.clone()))
            }
            _ => Err(fail(StatusCode::FORBIDDEN, "Forbidden")),
        }
    }
}

fn token_part(part: &str) -> bool {
    !part.is_empty()
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn fail(status: StatusCode, message: &'static str) -> Response {
    let mut response = Response::new(Body::from(message));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    response
}

async fn handle(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    let mut stopped = shared.stopped.clone();
    let forward = forward(Arc::clone(&shared), request);
    let forward = async move {
        match shared.context.clone() {
            Some(context) => context.scope(forward).await,
            None => forward.await,
        }
    };
    tokio::select! {
        response = forward => response,
        _ = stopped.wait_for(|stop| *stop) => {
            fail(StatusCode::SERVICE_UNAVAILABLE, "Patterm is stopping")
        }
    }
}

async fn forward(shared: Arc<Shared>, request: Request) -> Response {
    // No browsers, DNS rebinding, caller-chosen endpoints or redirects.
    let host = format!("127.0.0.1:{}", shared.port);
    let headers = request.headers();
    if headers.get(header::HOST).map(HeaderValue::as_bytes) != Some(host.as_bytes())
        || headers.contains_key(header::ORIGIN)
    {
        return fail(StatusCode::FORBIDDEN, "Forbidden");
    }
    let method = request.method().clone();
    if ![Method::POST, Method::GET, Method::DELETE].contains(&method) {
        return fail(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    let (server, identity) = match shared.verify(headers.get(AUTHORIZATION_HEADER)) {
        Ok(route) => route,
        Err(response) => return response,
    };
    let path = format!("/{}", utf8_percent_encode(&server, COMPONENT));
    if request.uri().scheme().is_some()
        || request.uri().path_and_query().map(|p| p.as_str()) != Some(path.as_str())
    {
        return fail(StatusCode::FORBIDDEN, "Forbidden");
    }
    let mut endpoint = match shared.upstream.endpoint(&server, &identity, None).await {
        Ok(endpoint) => endpoint,
        Err(error) => {
            tracing::debug!(%error, "the MCP proxy's server lookup failed");
            return fail(StatusCode::BAD_GATEWAY, UNREACHABLE);
        }
    };
    let (parts, body) = request.into_parts();
    let body = match read_body(body).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let body = (method == Method::POST).then_some(body);

    let mut upstream = match send(
        &shared.client,
        &method,
        &parts.headers,
        body.clone(),
        &endpoint,
    )
    .await
    {
        Ok(response) => response,
        Err(response) => return response,
    };
    if upstream.status() == StatusCode::UNAUTHORIZED
        && let Some(sent) = endpoint.authorization().map(str::to_owned)
    {
        let rejected = strip_bearer(&sent);
        let refreshed = match shared
            .upstream
            .endpoint(&server, &identity, Some(rejected))
            .await
        {
            Ok(refreshed) => refreshed,
            Err(error) => {
                tracing::debug!(%error, "the MCP proxy's refresh failed");
                return fail(StatusCode::BAD_GATEWAY, UNREACHABLE);
            }
        };
        // Only a different bearer is worth another try.
        if refreshed.authorization() != Some(sent.as_str()) {
            drop(upstream);
            endpoint = refreshed;
            upstream = match send(&shared.client, &method, &parts.headers, body, &endpoint).await {
                Ok(response) => response,
                Err(response) => return response,
            };
        }
    }
    // Upstream sign-in belongs in Patterm's settings, never the harness's.
    if matches!(
        upstream.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ) {
        return fail(StatusCode::BAD_GATEWAY, AUTH_FAILED);
    }
    relay(upstream, shared.stopped.clone())
}

/// The request body, refused past [`MAX_BODY`].
async fn read_body(body: Body) -> Result<Bytes, Response> {
    let mut stream = body.into_data_stream();
    let mut read = Vec::new();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return Err(fail(StatusCode::BAD_GATEWAY, UNREACHABLE));
        };
        if read.len() + chunk.len() > MAX_BODY {
            return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, "MCP request too large"));
        }
        read.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(read))
}

async fn send(
    client: &reqwest::Client,
    method: &Method,
    incoming: &HeaderMap,
    body: Option<Bytes>,
    endpoint: &Endpoint,
) -> Result<reqwest::Response, Response> {
    let mut headers = HeaderMap::new();
    for (name, value) in &endpoint.headers {
        let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) else {
            tracing::debug!("the MCP proxy skipped an invalid configured header");
            continue;
        };
        headers.append(name, value);
    }
    for name in FORWARDED_REQUEST {
        if endpoint.has(name) {
            continue;
        }
        if let Some(value) = incoming.get(name) {
            headers.insert(HeaderName::from_static(name), value.clone());
        }
    }
    let mut request = client
        .request(method.clone(), &endpoint.url)
        .headers(headers);
    if let Some(body) = body {
        request = request.body(body);
    }
    let response = request.send().await.map_err(|error| {
        tracing::debug!(error = %error.without_url(), "the MCP proxy's upstream request failed");
        fail(StatusCode::BAD_GATEWAY, UNREACHABLE)
    })?;
    // Fetch's `redirect: 'error'` treated every redirect as a failure.
    if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return Err(fail(StatusCode::BAD_GATEWAY, UNREACHABLE));
    }
    Ok(response)
}

/// The upstream response, streamed as it arrives. A client that leaves
/// drops the body and with it the upstream request; stopping ends it too.
fn relay(upstream: reqwest::Response, mut stopped: watch::Receiver<bool>) -> Response {
    let mut response = Response::builder().status(upstream.status());
    for name in FORWARDED_RESPONSE {
        if let Some(value) = upstream.headers().get(name) {
            response = response.header(name, value.clone());
        }
    }
    let stop = async move {
        let _ = stopped.wait_for(|stop| *stop).await;
    };
    let body = Body::from_stream(upstream.bytes_stream().take_until(Box::pin(stop)));
    response
        .body(body)
        .unwrap_or_else(|_| fail(StatusCode::BAD_GATEWAY, UNREACHABLE))
}

/// The token in an `Authorization` value, as TypeScript's
/// `replace(/^Bearer\s+/i, '')` took it.
fn strip_bearer(authorization: &str) -> &str {
    match (authorization.get(..6), authorization.get(6..)) {
        (Some(scheme), Some(rest))
            if scheme.eq_ignore_ascii_case("bearer") && rest.starts_with(char::is_whitespace) =>
        {
            rest.trim_start()
        }
        _ => authorization,
    }
}
