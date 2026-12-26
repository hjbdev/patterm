//! Connections to one server through rmcp: Streamable HTTP with Patterm's
//! headers, or a stdio child.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::stream::BoxStream;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{ClientJsonRpcMessage, ClientRequest};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::streamable_http_client::{
    SseError, StreamableHttpClient, StreamableHttpClientTransportConfig, StreamableHttpError,
    StreamableHttpPostResponse, StreamableHttpResponseLimits,
};
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{ClientHandler, ServiceExt as _};
use sse_stream::Sse;
use tokio::io::AsyncReadExt as _;

use crate::config::{Auth, ServerConfig, Transport};
use crate::error::Error;
use crate::tokens::Tokens;

/// How long `initialize` may take, as in TypeScript.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// The largest JSON response or SSE event accepted from a server. rmcp's
/// default, set here so a change upstream can't move it.
pub const RESPONSE_CAP: usize = 16 * 1024 * 1024;
/// Characters of a stdio server's stderr kept for connection errors.
const STDERR_TAIL: usize = 2000;

/// Headers rmcp sets itself and refuses from callers.
const RESERVED: &[&str] = &["accept", "mcp-session-id", "last-event-id"];

#[derive(Clone, Debug)]
pub struct ConnectOptions {
    /// The environment stdio servers start from, before their own. `None`
    /// means this process's.
    pub env: Option<BTreeMap<String, String>>,
    pub timeout: Duration,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            env: None,
            timeout: CONNECT_TIMEOUT,
        }
    }
}

type HttpError = StreamableHttpError<reqwest::Error>;

/// rmcp's reqwest client with Patterm's headers on every request. On any
/// 401, bare or with a challenge, it asks [`Tokens`] again with the refused
/// bearer and retries once, only if that produced a different one.
/// Credentials come from the settings it connected with, so a server whose
/// settings change never gets the new ones; the next connection does.
#[derive(Clone)]
pub(crate) struct AuthorisedHttp {
    http: reqwest::Client,
    tokens: Tokens,
    server: Arc<ServerConfig>,
}

impl AuthorisedHttp {
    pub fn new(tokens: Tokens, server: &ServerConfig) -> Self {
        crate::ensure_crypto();
        let http = reqwest::Client::builder()
            // A redirect could carry the bearer to another host.
            .redirect(reqwest::redirect::Policy::none())
            // rmcp's default: reusing a half-read connection stalls on
            // delayed ACKs.
            .pool_max_idle_per_host(0)
            .no_proxy()
            .build()
            .unwrap_or_default();
        Self {
            http,
            tokens,
            server: Arc::new(server.clone()),
        }
    }

    async fn headers(&self, rejected: Option<&str>) -> Result<BTreeMap<String, String>, HttpError> {
        self.tokens
            .headers(&self.server, rejected)
            .await
            .map_err(|error| HttpError::UnexpectedServerResponse(Cow::Owned(error.to_string())))
    }

    async fn authorised<T, F, Fut>(&self, send: F) -> Result<T, HttpError>
    where
        F: Fn(HashMap<HeaderName, HeaderValue>) -> Fut,
        Fut: Future<Output = Result<T, HttpError>>,
    {
        let headers = self.headers(None).await?;
        let sent = bearer(&headers);
        let result = send(header_map(&headers)).await;
        if let Some(token) = sent.as_deref()
            && unauthorised(&result)
        {
            let next = self.headers(Some(token)).await?;
            if bearer(&next).is_some_and(|next| next != token) {
                return send(header_map(&next)).await;
            }
        }
        result
    }
}

fn bearer(headers: &BTreeMap<String, String>) -> Option<String> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .and_then(|(_, value)| {
            let (scheme, token) = value.split_once(' ')?;
            scheme
                .eq_ignore_ascii_case("bearer")
                .then(|| token.trim().to_owned())
        })
}

fn header_map(headers: &BTreeMap<String, String>) -> HashMap<HeaderName, HeaderValue> {
    headers
        .iter()
        .filter(|(name, _)| {
            !RESERVED
                .iter()
                .any(|reserved| name.eq_ignore_ascii_case(reserved))
        })
        .filter_map(|(name, value)| {
            let parsed = HeaderName::try_from(name.as_str())
                .ok()
                .zip(HeaderValue::try_from(value.as_str()).ok());
            if parsed.is_none() {
                // The name only: values can be credentials.
                tracing::debug!(header = %name, "skipping an MCP header that isn't valid HTTP");
            }
            parsed
        })
        .collect()
}

/// rmcp reports a 401 three ways: with a challenge, as an unexpected
/// response on POST, or as a status error on GET.
fn unauthorised<T>(result: &Result<T, HttpError>) -> bool {
    match result {
        Err(HttpError::AuthRequired(_)) => true,
        Err(HttpError::UnexpectedServerResponse(message)) => message.starts_with("HTTP 401 "),
        Err(HttpError::Client(error)) => error.status() == Some(reqwest::StatusCode::UNAUTHORIZED),
        _ => false,
    }
}

impl StreamableHttpClient for AuthorisedHttp {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        self.post_message_with_response_limits(
            uri,
            message,
            session_id,
            None,
            custom_headers,
            response_limits(),
        )
        .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        let mcp_name = events_poll_mcp_name(&message);
        self.authorised(|mut headers| {
            headers.extend(custom_headers.clone());
            if let Some(value) = mcp_name.clone() {
                headers
                    .entry(HeaderName::from_static("mcp-name"))
                    .or_insert(value);
            }
            self.http.post_message_with_response_limits(
                uri.clone(),
                message.clone(),
                session_id.clone(),
                None,
                headers,
                limits,
            )
        })
        .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), HttpError> {
        self.authorised(|mut headers| {
            headers.extend(custom_headers.clone());
            self.http
                .delete_session(uri.clone(), session_id.clone(), None, headers)
        })
        .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxStream<'static, Result<Sse, SseError>>, HttpError> {
        self.get_stream_with_max_sse_event_size(
            uri,
            session_id,
            last_event_id,
            None,
            custom_headers,
            RESPONSE_CAP,
        )
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<BoxStream<'static, Result<Sse, SseError>>, HttpError> {
        self.authorised(|mut headers| {
            headers.extend(custom_headers.clone());
            self.http.get_stream_with_max_sse_event_size(
                uri.clone(),
                session_id.clone(),
                last_event_id.clone(),
                None,
                headers,
                max_sse_event_size,
            )
        })
        .await
    }
}

/// Returns the SEP-3415 `Mcp-Name` header value (`params.name`) for outgoing
/// `events/poll` requests, which rmcp 3.12's core header table doesn't derive
/// for custom methods.
fn events_poll_mcp_name(message: &ClientJsonRpcMessage) -> Option<HeaderValue> {
    let ClientJsonRpcMessage::Request(request) = message else {
        return None;
    };
    let ClientRequest::CustomRequest(custom) = &request.request else {
        return None;
    };
    if custom.method != "events/poll" {
        return None;
    }
    let name = custom
        .params
        .as_ref()?
        .get("name")
        .and_then(serde_json::Value::as_str)?;
    HeaderValue::from_str(name).ok()
}

/// Says why `initialize` failed, in one of a few fixed kinds rather than
/// rmcp's transport type names. Only a JSON-RPC error's message is the
/// server's own words, quoted through `redact`.
fn describe(
    error: &rmcp::service::ClientInitializeError,
    stdio: bool,
    redact: &Redactor,
) -> String {
    use rmcp::service::ClientInitializeError as Init;
    match error {
        Init::ConnectionClosed(_) if stdio => PROCESS_EXITED.to_owned(),
        Init::ConnectionClosed(_) => {
            "the server closed the connection before it finished starting".to_owned()
        }
        Init::JsonRpcError(data) => refusal("start", data, redact),
        Init::TransportError { error, .. } => transport(error),
        _ => PROTOCOL.to_owned(),
    }
}

/// Says why `tools/list` failed, in the same kinds as [`describe`].
fn describe_listing(error: &rmcp::ServiceError, redact: &Redactor) -> String {
    use rmcp::ServiceError as Service;
    match error {
        Service::McpError(data) => refusal("list its tools", data, redact),
        Service::TransportSend(error) => transport(error),
        Service::TransportClosed => "the server closed the connection".to_owned(),
        Service::Timeout { .. } => "the server did not answer".to_owned(),
        _ => PROTOCOL.to_owned(),
    }
}

/// A JSON-RPC error: its code, and its message as the server's own words,
/// which often say what's wrong ("invalid API key").
fn refusal(action: &str, data: &rmcp::model::ErrorData, redact: &Redactor) -> String {
    format!(
        "the server refused to {action} (JSON-RPC error {}). The server said: {}",
        data.code.0,
        redact.quote(&data.message, MAX_QUOTE)
    )
}

/// A transport failure in words. rmcp's own messages for an unexpected
/// reply quote its body, which stays out: it can be anything the server
/// or a proxy in front of it sent.
fn transport(error: &rmcp::transport::DynamicTransportError) -> String {
    match error.error.downcast_ref::<HttpError>() {
        Some(StreamableHttpError::Client(error)) => unreachable_http(error),
        Some(StreamableHttpError::UnexpectedServerResponse(text)) => text
            .strip_prefix("HTTP ")
            .and_then(|rest| rest.split_once(':'))
            .map_or_else(
                || PROTOCOL.to_owned(),
                |(status, _)| format!("the server answered HTTP {status}"),
            ),
        Some(StreamableHttpError::HttpStatus(status)) => {
            format!("the server answered HTTP {}", status.status)
        }
        Some(StreamableHttpError::AuthRequired(_) | StreamableHttpError::InsufficientScope(_)) => {
            "the server needs a sign-in".to_owned()
        }
        Some(_) => PROTOCOL.to_owned(),
        // Only the HTTP transport's errors are HTTP errors; a child's are
        // its pipes failing.
        None => PROCESS_EXITED.to_owned(),
    }
}

const PROTOCOL: &str = "the server's reply didn't follow the MCP protocol";
const PROCESS_EXITED: &str = "the server's process exited while starting";
/// Characters of the server's own words kept in an error.
const MAX_QUOTE: usize = 500;

/// A request that never reached the server, with its innermost cause,
/// such as a refused connection or an unknown host. The address shown
/// drops any query and user info, where credentials can ride.
fn unreachable_http(error: &reqwest::Error) -> String {
    let mut cause: &dyn std::error::Error = error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    let target = error.url().map_or_else(
        || "the server".to_owned(),
        |url| {
            let mut url = url.clone();
            url.set_query(None);
            url.set_fragment(None);
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.to_string()
        },
    );
    if std::ptr::addr_eq(cause, error as &dyn std::error::Error) {
        format!("could not reach {target}")
    } else {
        format!("could not reach {target}: {cause}")
    }
}

/// Cuts every secret configured for a server out of text the server
/// wrote, before it goes into an error: env and header values, credentials
/// in its URL, an OAuth client secret, and the tokens Patterm holds.
struct Redactor(Vec<String>);

impl Redactor {
    /// Secrets shorter than this aren't cut out in place: redacting a PIN
    /// of `1` would mangle every `1`. Text holding one is withheld whole.
    const SHORTEST: usize = 4;
    const WITHHELD: &str = "diagnostic withheld because it may contain a configured secret";

    async fn of(server: &ServerConfig, tokens: &Tokens) -> Self {
        let mut secrets = tokens.held(&server.id).await;
        match &server.transport {
            Transport::Stdio { env, .. } => secrets.extend(env.values().cloned()),
            Transport::Http { url, headers, auth } => {
                for value in headers.values() {
                    secrets.push(value.clone());
                    // `Bearer <token>` and the like: the token alone too.
                    if let Some((_, credential)) = value.split_once(char::is_whitespace) {
                        secrets.push(credential.trim().to_owned());
                    }
                }
                if let Ok(url) = url::Url::parse(url) {
                    let raw = url
                        .query()
                        .into_iter()
                        .flat_map(|query| query.split('&'))
                        .filter_map(|pair| pair.split_once('=').map(|(_, value)| value))
                        .chain([url.username()])
                        .chain(url.password());
                    for value in raw {
                        secrets.push(value.to_owned());
                        secrets.push(
                            percent_encoding::percent_decode_str(value)
                                .decode_utf8_lossy()
                                .into_owned(),
                        );
                    }
                    // As a form decoder reads them: `+` a space, `%2B` a plus.
                    secrets.extend(url.query_pairs().map(|(_, value)| value.into_owned()));
                }
                if let Auth::Oauth {
                    client_secret: Some(secret),
                    ..
                } = auth
                {
                    secrets.push(secret.clone());
                }
            }
        }
        secrets.retain(|secret| !secret.is_empty());
        // Longest first, so a secret that contains another goes whole.
        secrets.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        Self(secrets)
    }

    /// `text` without the secrets, cut to its first `limit` characters.
    fn quote(&self, text: &str, limit: usize) -> String {
        const CUT: &str = "[redacted]";
        let mut text = text.to_owned();
        for secret in &self.0 {
            if secret.chars().count() >= Self::SHORTEST {
                text = text.replace(secret.as_str(), CUT);
            } else if text.replace(CUT, "").contains(secret.as_str()) {
                return Self::WITHHELD.to_owned();
            }
        }
        match text.char_indices().nth(limit) {
            Some((at, _)) => format!("{}…", &text[..at]),
            None => text,
        }
    }
}

fn response_limits() -> StreamableHttpResponseLimits {
    let mut limits = StreamableHttpResponseLimits::default();
    limits.max_json_response_size = RESPONSE_CAP;
    limits.max_sse_event_size = RESPONSE_CAP;
    limits
}

/// The Streamable HTTP settings Patterm pins. A 404 on a session fails the
/// request: rmcp would otherwise start a new session and replay the POST,
/// which could run a tool twice.
pub(crate) fn http_config(url: &str) -> StreamableHttpClientTransportConfig {
    StreamableHttpClientTransportConfig::with_uri(url)
        .reinit_on_expired_session(false)
        .max_json_response_size(RESPONSE_CAP)
        .max_sse_event_size(RESPONSE_CAP)
}

/// Connects to a server and completes `initialize` within the deadline.
/// Dropping the returned service closes the connection.
pub async fn connect<H: ClientHandler>(
    server: &ServerConfig,
    tokens: &Tokens,
    handler: H,
    options: &ConnectOptions,
) -> Result<RunningService<RoleClient, H>, Error> {
    if !server.enabled {
        return Err(Error::Disabled(server.name.clone()));
    }
    open(server, tokens, handler, options).await
}

/// [`connect`] without the enabled check. `server` stays the stored
/// settings, which [`Tokens`] compares credentials against.
async fn open<H: ClientHandler>(
    server: &ServerConfig,
    tokens: &Tokens,
    handler: H,
    options: &ConnectOptions,
) -> Result<RunningService<RoleClient, H>, Error> {
    let stderr = Arc::new(Mutex::new(String::new()));
    let mut reader = None;
    let served = match &server.transport {
        Transport::Http { url, .. } => {
            let transport = StreamableHttpClientTransport::with_client(
                AuthorisedHttp::new(tokens.clone(), server),
                http_config(url),
            );
            tokio::time::timeout(options.timeout, handler.serve(transport)).await
        }
        Transport::Stdio { command, args, env } => {
            let mut merged: BTreeMap<String, String> = match &options.env {
                Some(base) => base.clone(),
                None => std::env::vars().collect(),
            };
            merged.extend(env.iter().map(|(key, value)| (key.clone(), value.clone())));
            let mut child = tokio::process::Command::new(command);
            child.args(args).env_clear().envs(&merged);
            let (transport, pipe) = TokioChildProcess::builder(child)
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|error| {
                    Error::Connect(format!(
                        "{}: could not start {command}: {error}",
                        server.name
                    ))
                })?;
            if let Some(pipe) = pipe {
                reader = Some(tokio::spawn(keep_tail(pipe, stderr.clone())));
            }
            tokio::time::timeout(options.timeout, handler.serve(transport)).await
        }
    };
    let stdio = matches!(server.transport, Transport::Stdio { .. });
    let failed = match served {
        Ok(Ok(service)) => return Ok(service),
        Ok(Err(error)) => Some(error),
        Err(_) => None,
    };
    let redact = Redactor::of(server, tokens).await;
    let message = match failed {
        Some(error) => format!("{}: {}", server.name, describe(&error, stdio, &redact)),
        None => format!(
            "{} did not answer within {} seconds",
            server.name,
            options.timeout.as_secs_f64().round()
        ),
    };
    // A server that exits writes its last words as stdout closes; let the
    // reader catch up briefly before quoting them.
    if let Some(reader) = reader {
        let _ = tokio::time::timeout(Duration::from_millis(250), reader).await;
    }
    let tail = stderr
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let lines: Vec<&str> = tail.trim().lines().collect();
    let detail = redact.quote(
        &lines[lines.len().saturating_sub(3)..].join("\n"),
        MAX_QUOTE,
    );
    Err(Error::Connect(if detail.is_empty() {
        message
    } else {
        format!("{message}\n{detail}")
    }))
}

/// Keeps the last [`STDERR_TAIL`] characters a stdio server wrote.
async fn keep_tail(mut pipe: tokio::process::ChildStderr, tail: Arc<Mutex<String>>) {
    let mut buffer = [0u8; 4096];
    while let Ok(read) = pipe.read(&mut buffer).await {
        if read == 0 {
            break;
        }
        let mut tail = tail.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        tail.push_str(&String::from_utf8_lossy(&buffer[..read]));
        let excess = tail.chars().count().saturating_sub(STDERR_TAIL);
        if excess > 0 {
            let cut = tail
                .char_indices()
                .nth(excess)
                .map_or(tail.len(), |(at, _)| at);
            tail.drain(..cut);
        }
    }
}

/// Settings' Test: connects on its own, whether or not the server is
/// enabled, lists up to 1,000 tool names and disconnects. The deadline
/// covers the whole test.
pub async fn probe(
    server: &ServerConfig,
    tokens: &Tokens,
    options: &ConnectOptions,
) -> Result<Vec<String>, Error> {
    let listed = async {
        let service = open(server, tokens, (), options).await?;
        let mut names = Vec::new();
        let mut cursor = None;
        loop {
            let page = service
                .list_tools(Some(
                    rmcp::model::PaginatedRequestParams::default().with_cursor(cursor),
                ))
                .await;
            let page = match page {
                Ok(page) => page,
                Err(error) => {
                    let redact = Redactor::of(server, tokens).await;
                    return Err(Error::Request(format!(
                        "{}: {}",
                        server.name,
                        describe_listing(&error, &redact)
                    )));
                }
            };
            names.extend(page.tools.into_iter().map(|tool| tool.name.into_owned()));
            cursor = page.next_cursor;
            if cursor.is_none() || names.len() >= crate::hub::MAX_TOOLS_PER_SERVER {
                break;
            }
        }
        let _ = service.cancel().await;
        Ok(names)
    };
    tokio::time::timeout(options.timeout, listed)
        .await
        .map_err(|_| {
            Error::Connect(format!(
                "The server did not answer within {} seconds",
                options.timeout.as_secs()
            ))
        })?
}
