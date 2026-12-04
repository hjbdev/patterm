//! `--mcp-bridge <server>`: relays newline-delimited JSON-RPC between stdio
//! and one external server's Streamable HTTP endpoint, for harnesses that
//! only take fixed headers (OpenCode).
//!
//! It is a transparent relay, not an MCP peer: the harness negotiates with
//! the server itself, and every request, response and notification passes
//! through unchanged both ways, so server-to-client requests such as
//! elicitation reach the harness and its replies reach the server. Headers
//! come from Patterm's socket before each request, so a refreshed token is
//! used without a restart; the bridge only adds the session and protocol
//! headers the transport would.

use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::{Map, Value, json};
use ureq::http::{self, Response};
use ureq::{Agent, Body};

use super::{EnvConfig, PersistentSocket, attach_auth};

/// The largest JSON response or SSE event the bridge reads, as the hub's.
const MAX_MESSAGE: u64 = 16 * 1024 * 1024;
/// How much of a failed response's body goes into the error.
const MAX_ERROR_BODY: u64 = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long ending the session may hold up the bridge's exit.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
// The TypeScript transport's reconnection defaults.
const RECONNECT_INITIAL_MS: f64 = 1_000.0;
const RECONNECT_GROWTH: f64 = 1.5;
const RECONNECT_MAX_MS: f64 = 30_000.0;
const RECONNECT_ATTEMPTS: u32 = 2;

struct Endpoint {
    url: String,
    headers: Vec<(String, String)>,
}

impl Endpoint {
    fn authorization(&self) -> Option<&str> {
        self.headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .map(|(_, value)| value.as_str())
    }
}

struct Bridge {
    cfg: EnvConfig,
    server: String,
    socket: PersistentSocket,
    agent: Agent,
    /// Fixed at start: a session belongs to one URL.
    url: String,
    headers: Mutex<Vec<(String, String)>>,
    session: Mutex<Option<String>>,
    protocol_version: Mutex<Option<String>>,
    /// `initialize` requests awaiting their result, by JSON text of `id`.
    initializing: Mutex<HashSet<String>>,
    /// A `retry:` the server sent, in milliseconds; 0 for none.
    server_retry_ms: AtomicU64,
    closing: AtomicBool,
    stdout: Mutex<io::Stdout>,
}

pub(crate) fn run(cfg: &EnvConfig, args: &[String]) -> Result<()> {
    let server = args
        .first()
        .ok_or_else(|| anyhow!("missing MCP server ID"))?
        .clone();
    let socket = PersistentSocket::new(cfg.socket_path.clone(), None);
    // The first lookup must succeed; later ones fall back to these headers.
    let endpoint = lookup(&socket, cfg, &server, None)?;
    let bridge = Arc::new(Bridge {
        cfg: cfg.clone(),
        server,
        socket,
        agent: agent(),
        url: endpoint.url,
        headers: Mutex::new(endpoint.headers),
        session: Mutex::new(None),
        protocol_version: Mutex::new(None),
        initializing: Mutex::new(HashSet::new()),
        server_retry_ms: AtomicU64::new(0),
        closing: AtomicBool::new(false),
        stdout: Mutex::new(io::stdout()),
    });

    // Notifications and replies go one at a time, in the order the harness
    // wrote them; requests each get a thread, since a response can stream
    // for as long as a tool runs.
    let (ordered, queue) = mpsc::channel::<String>();
    {
        let bridge = Arc::clone(&bridge);
        thread::spawn(move || {
            for line in queue {
                bridge.forward(&line, None);
            }
        });
    }

    let mut stdin = BufReader::new(io::stdin().lock());
    let mut line = String::new();
    loop {
        line.clear();
        if stdin.read_line(&mut line)? == 0 {
            break;
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(text) {
            Ok(message) => message,
            Err(error) => {
                eprintln!("patterm-mcp bridge: ignoring a line that isn't JSON: {error}");
                continue;
            }
        };
        let request = message.get("method").is_some() && message.get("id").is_some();
        if !request {
            let _ = ordered.send(text.to_owned());
            continue;
        }
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        if message.get("method").and_then(Value::as_str) == Some("initialize") {
            lock(&bridge.initializing).insert(id.to_string());
        }
        let bridge = Arc::clone(&bridge);
        let text = text.to_owned();
        thread::spawn(move || bridge.forward(&text, Some(id)));
    }
    bridge.close();
    Ok(())
}

// rustls deprecates ring's provider for lacking post-quantum key exchange;
// it is deliberate, as the provider the server uses, keeping aws-lc's C
// build out.
#[allow(deprecated)]
fn agent() -> Agent {
    // ring, as the server uses, and the platform's trust store.
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    Agent::config_builder()
        .tls_config(tls)
        // Status codes are handled here, never as errors.
        .http_status_as_error(false)
        // A redirect could carry the session or a bearer elsewhere.
        .max_redirects(0)
        // Like Node's fetch, which the TypeScript bridge used.
        .proxy(None)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .build()
        .new_agent()
}

/// Asks Patterm for the server's URL and headers, passing a bearer the
/// server refused so Patterm refreshes it.
fn lookup(
    socket: &PersistentSocket,
    cfg: &EnvConfig,
    server: &str,
    rejected: Option<&str>,
) -> Result<Endpoint> {
    let mut request = Map::new();
    request.insert("op".to_owned(), json!("mcp-endpoint"));
    request.insert("server".to_owned(), json!(server));
    request.insert("rejected".to_owned(), json!(rejected));
    attach_auth(&mut request, cfg, false, true, None)?;
    let result = socket.request(request)?.result;
    let url = result
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Patterm returned no URL for this MCP server"))?
        .to_owned();
    let headers = result
        .get("headers")
        .and_then(Value::as_object)
        .map(|headers| {
            headers
                .iter()
                .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    Ok(Endpoint { url, headers })
}

/// What one SSE stream delivered.
struct StreamEnd {
    last_event_id: Option<String>,
    /// The server sent an event ID, so it can resume the stream.
    primed: bool,
    /// A response or error arrived, which ends a request's stream.
    responded: bool,
    error: Option<String>,
}

impl Bridge {
    /// Sends one message upstream. A request that fails gets an error reply,
    /// or the harness would wait for it forever.
    fn forward(self: &Arc<Self>, body: &str, request: Option<Value>) {
        let initialize = request.is_some()
            && serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|message| message.get("method").cloned())
                == Some(json!("initialize"));
        let sent = self.post(body, initialize, request.as_ref());
        if let Err(message) = sent {
            match request {
                Some(id) => {
                    if initialize {
                        lock(&self.initializing).remove(&id.to_string());
                    }
                    self.reply_error(&id, &message);
                }
                None => eprintln!("patterm-mcp bridge: {message}"),
            }
        }
    }

    fn post(
        self: &Arc<Self>,
        body: &str,
        initialize: bool,
        request: Option<&Value>,
    ) -> Result<(), String> {
        let accept = "application/json, text/event-stream".to_owned();
        let extra = [
            ("content-type", "application/json".to_owned()),
            ("accept", accept),
        ];
        let response = self.fetch(
            http::Method::POST,
            Some(body.as_bytes()),
            &extra,
            !initialize,
            None,
        )?;
        let status = response.status();
        if initialize && status.is_success() {
            *lock(&self.session) = header(&response, "mcp-session-id");
        }
        if !status.is_success() {
            let text = read_error_body(response);
            // A server may answer a request it refuses with a JSON-RPC error.
            if status == http::StatusCode::BAD_REQUEST
                && let Some(id) = request
                && let Ok(message) = serde_json::from_str::<Value>(&text)
                && message.get("error").is_some()
                && message.get("id") == Some(id)
            {
                self.deliver(&text, &message);
                return Ok(());
            }
            return Err(format!("Error POSTing to endpoint: {text}"));
        }
        if status == http::StatusCode::ACCEPTED {
            if !initialize
                && request.is_none()
                && serde_json::from_str::<Value>(body)
                    .ok()
                    .and_then(|message| message.get("method").cloned())
                    == Some(json!("notifications/initialized"))
            {
                self.subscribe();
            }
            return Ok(());
        }
        if request.is_none() {
            // Nothing answers a notification or a reply.
            return Ok(());
        }
        match media_type(&response).as_deref() {
            Some("text/event-stream") => self.relay(response, false, request),
            Some("application/json") => {
                let text = response
                    .into_body()
                    .into_with_config()
                    .limit(MAX_MESSAGE)
                    .read_to_string()
                    .map_err(|error| format!("could not read the MCP response: {error}"))?;
                let value: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("the MCP server returned invalid JSON: {error}"))?;
                match &value {
                    Value::Array(messages) => {
                        for message in messages {
                            self.deliver(&message.to_string(), message);
                        }
                    }
                    message => self.deliver(&text, message),
                }
                Ok(())
            }
            other => Err(format!(
                "Unexpected content type: {}",
                other.unwrap_or("none")
            )),
        }
    }

    /// Opens the GET stream for messages the server starts, such as
    /// resource updates. A server without one answers 405.
    fn subscribe(self: &Arc<Self>) {
        let bridge = Arc::clone(self);
        thread::spawn(move || match bridge.open_stream(None) {
            Ok(Some(response)) => {
                if let Err(message) = bridge.relay(response, true, None) {
                    eprintln!("patterm-mcp bridge: {message}");
                }
            }
            Ok(None) => {}
            Err(message) => eprintln!("patterm-mcp bridge: {message}"),
        });
    }

    /// A GET stream, resuming after `last_event_id` when given. `None` when
    /// the server has no such stream.
    fn open_stream(&self, last_event_id: Option<&str>) -> Result<Option<Response<Body>>, String> {
        let mut extra = vec![("accept", "text/event-stream".to_owned())];
        if let Some(id) = last_event_id {
            extra.push(("last-event-id", id.to_owned()));
        }
        let response = self.fetch(http::Method::GET, None, &extra, true, None)?;
        let status = response.status();
        if status == http::StatusCode::METHOD_NOT_ALLOWED {
            return Ok(None);
        }
        if !status.is_success() {
            drop(read_error_body(response));
            return Err(format!(
                "Failed to open SSE stream: {}",
                status.canonical_reason().unwrap_or(status.as_str())
            ));
        }
        Ok(Some(response))
    }

    /// Relays an SSE stream's messages, resuming it as the TypeScript
    /// transport does: a GET stream always, a request's stream only once
    /// the server has sent an event ID, and neither once a response came.
    fn relay(
        &self,
        mut response: Response<Body>,
        mut reconnectable: bool,
        request: Option<&Value>,
    ) -> Result<(), String> {
        loop {
            let end = self.read_stream(response);
            if self.closing.load(Ordering::Acquire) || end.responded {
                return Ok(());
            }
            if !(reconnectable || end.primed) {
                return match (request, end.error) {
                    (None, None) => Ok(()),
                    (None, Some(error)) => Err(error),
                    (Some(_), error) => Err(error.unwrap_or_else(|| {
                        "the MCP server ended the response stream without answering".to_owned()
                    })),
                };
            }
            if let Some(error) = end.error {
                eprintln!("patterm-mcp bridge: {error}");
            }
            match self.reopen(end.last_event_id.as_deref())? {
                Some(next) => {
                    response = next;
                    reconnectable = true;
                }
                None if request.is_some() => {
                    return Err("the MCP server can't resume the response stream".to_owned());
                }
                None => return Ok(()),
            }
        }
    }

    fn reopen(&self, last_event_id: Option<&str>) -> Result<Option<Response<Body>>, String> {
        let mut attempt = 0;
        loop {
            if attempt >= RECONNECT_ATTEMPTS {
                return Err(format!(
                    "Maximum reconnection attempts ({RECONNECT_ATTEMPTS}) exceeded."
                ));
            }
            thread::sleep(self.reconnect_delay(attempt));
            if self.closing.load(Ordering::Acquire) {
                return Ok(None);
            }
            match self.open_stream(last_event_id) {
                Ok(response) => return Ok(response),
                Err(message) => {
                    eprintln!("patterm-mcp bridge: Failed to reconnect SSE stream: {message}");
                    attempt += 1;
                }
            }
        }
    }

    fn reconnect_delay(&self, attempt: u32) -> Duration {
        let server = self.server_retry_ms.load(Ordering::Relaxed);
        if server > 0 {
            return Duration::from_millis(server);
        }
        let delay = RECONNECT_INITIAL_MS * RECONNECT_GROWTH.powi(attempt as i32);
        Duration::from_millis(delay.min(RECONNECT_MAX_MS) as u64)
    }

    fn read_stream(&self, response: Response<Body>) -> StreamEnd {
        let mut end = StreamEnd {
            last_event_id: None,
            primed: false,
            responded: false,
            error: None,
        };
        let reader = response
            .into_body()
            .into_with_config()
            .limit(u64::MAX)
            .reader();
        let mut events = SseReader::new(reader);
        loop {
            let event = match events.next() {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(error) => {
                    end.error = Some(format!("SSE stream disconnected: {error}"));
                    break;
                }
            };
            if let Some(retry) = events.retry.take() {
                self.server_retry_ms.store(retry, Ordering::Relaxed);
            }
            if let Some(id) = event.id {
                end.last_event_id = Some(id);
                end.primed = true;
            }
            if event.data.is_empty() || !(event.event.is_empty() || event.event == "message") {
                continue;
            }
            match serde_json::from_str::<Value>(&event.data) {
                Ok(message) => {
                    if is_response(&message) {
                        end.responded = true;
                    }
                    self.deliver(&event.data, &message);
                }
                Err(error) => {
                    eprintln!("patterm-mcp bridge: ignoring an invalid SSE message: {error}")
                }
            }
        }
        end
    }

    /// Writes one upstream message to the harness as it came, on one line.
    fn deliver(&self, text: &str, message: &Value) {
        if let Some(id) = message.get("id")
            && lock(&self.initializing).remove(&id.to_string())
            && let Some(version) = message
                .get("result")
                .and_then(|result| result.get("protocolVersion"))
                .and_then(Value::as_str)
        {
            // Later requests carry the negotiated version.
            *lock(&self.protocol_version) = Some(version.to_owned());
        }
        // JSON strings can't hold raw line breaks, so any are whitespace.
        let line: String = text
            .chars()
            .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
            .collect();
        let mut out = lock(&self.stdout);
        let _ = out
            .write_all(line.as_bytes())
            .and_then(|()| out.write_all(b"\n"))
            .and_then(|()| out.flush());
    }

    fn reply_error(&self, id: &Value, message: &str) {
        let reply = json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32603, "message": message }
        });
        self.deliver(&reply.to_string(), &reply);
    }

    /// Ends the session when the harness closes stdin. A server may refuse
    /// with 405; either way the bridge exits.
    fn close(&self) {
        self.closing.store(true, Ordering::Release);
        if lock(&self.session).is_none() {
            return;
        }
        let _ = self.fetch(http::Method::DELETE, None, &[], true, Some(CLOSE_TIMEOUT));
    }

    /// Sends one HTTP request with Patterm's current headers. On a 401 to a
    /// bearer, asks for fresh headers and retries once, only if the bearer
    /// changed.
    fn fetch(
        &self,
        method: http::Method,
        body: Option<&[u8]>,
        extra: &[(&str, String)],
        with_session: bool,
        timeout: Option<Duration>,
    ) -> Result<Response<Body>, String> {
        let endpoint = self.current(None)?;
        let response = self.exchange(&method, body, extra, with_session, timeout, &endpoint)?;
        if response.status() != http::StatusCode::UNAUTHORIZED {
            return Ok(response);
        }
        let Some(sent) = endpoint.authorization() else {
            return Ok(response);
        };
        let refreshed = self.current(Some(strip_bearer(sent)))?;
        match refreshed.authorization() {
            Some(next) if next != sent => {
                drop(response);
                self.exchange(&method, body, extra, with_session, timeout, &refreshed)
            }
            _ => Ok(response),
        }
    }

    fn exchange(
        &self,
        method: &http::Method,
        body: Option<&[u8]>,
        extra: &[(&str, String)],
        with_session: bool,
        timeout: Option<Duration>,
        endpoint: &Endpoint,
    ) -> Result<Response<Body>, String> {
        // Patterm's headers come last and win, as the TypeScript bridge's did.
        let mut headers: Vec<(String, String)> = Vec::new();
        if with_session && let Some(session) = lock(&self.session).clone() {
            headers.push(("mcp-session-id".to_owned(), session));
        }
        if let Some(version) = lock(&self.protocol_version).clone() {
            headers.push(("mcp-protocol-version".to_owned(), version));
        }
        for (name, value) in extra {
            headers.push(((*name).to_owned(), value.clone()));
        }
        for (name, value) in &endpoint.headers {
            headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
            headers.push((name.clone(), value.clone()));
        }
        let mut builder = http::Request::builder()
            .method(method.clone())
            .uri(&self.url);
        for (name, value) in &headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let unreachable =
            |error: ureq::Error| format!("Patterm could not reach this MCP server: {error}");
        let invalid = |error: http::Error| format!("invalid MCP request: {error}");
        match body {
            Some(body) => {
                let request = builder.body(body).map_err(invalid)?;
                let request = match timeout {
                    Some(limit) => self
                        .agent
                        .configure_request(request)
                        .timeout_global(Some(limit))
                        .build(),
                    None => request,
                };
                self.agent.run(request).map_err(unreachable)
            }
            None => {
                let request = builder.body(()).map_err(invalid)?;
                let request = match timeout {
                    Some(limit) => self
                        .agent
                        .configure_request(request)
                        .timeout_global(Some(limit))
                        .build(),
                    None => request,
                };
                self.agent.run(request).map_err(unreachable)
            }
        }
    }

    /// Patterm's current headers for the server, or the last ones when
    /// Patterm can't answer, such as while it restarts. Headers for a
    /// server that has moved are never sent to its old address.
    fn current(&self, rejected: Option<&str>) -> Result<Endpoint, String> {
        match lookup(&self.socket, &self.cfg, &self.server, rejected) {
            Ok(endpoint) if endpoint.url != self.url => Err(
                "This MCP server's address changed in Patterm. Restart the agent to use it."
                    .to_owned(),
            ),
            Ok(endpoint) => {
                *lock(&self.headers) = endpoint.headers.clone();
                Ok(Endpoint {
                    url: self.url.clone(),
                    headers: endpoint.headers,
                })
            }
            Err(_) => Ok(Endpoint {
                url: self.url.clone(),
                headers: lock(&self.headers).clone(),
            }),
        }
    }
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

fn header(response: &Response<Body>, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn media_type(response: &Response<Body>) -> Option<String> {
    header(response, "content-type").map(|value| {
        value
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    })
}

fn read_error_body(response: Response<Body>) -> String {
    response
        .into_body()
        .into_with_config()
        .limit(MAX_ERROR_BODY)
        .read_to_string()
        .unwrap_or_default()
}

fn is_response(message: &Value) -> bool {
    message.get("method").is_none()
        && message.get("id").is_some()
        && (message.get("result").is_some() || message.get("error").is_some())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct SseEvent {
    id: Option<String>,
    event: String,
    data: String,
}

/// A Server-Sent Events parser that bounds lines and events.
struct SseReader<R> {
    reader: BufReader<R>,
    retry: Option<u64>,
}

impl<R: Read> SseReader<R> {
    fn new(reader: R) -> Self {
        Self {
            reader: BufReader::new(reader),
            retry: None,
        }
    }

    /// The next event, or `None` at the end of the stream. An event cut off
    /// by the end is dropped, as the specification says.
    fn next(&mut self) -> io::Result<Option<SseEvent>> {
        let mut event = SseEvent {
            id: None,
            event: String::new(),
            data: String::new(),
        };
        let mut seen = false;
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = (&mut self.reader)
                .take(MAX_MESSAGE + 1)
                .read_until(b'\n', &mut line)?;
            if read == 0 {
                return Ok(None);
            }
            if line.last() != Some(&b'\n') {
                if line.len() as u64 > MAX_MESSAGE {
                    return Err(io::Error::other("an SSE line is too long"));
                }
                // The stream ended mid-line.
                return Ok(None);
            }
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.is_empty() {
                if !seen {
                    continue;
                }
                if event.data.ends_with('\n') {
                    event.data.pop();
                }
                return Ok(Some(event));
            }
            let text = String::from_utf8_lossy(&line);
            if text.starts_with(':') {
                continue;
            }
            let (field, value) = match text.split_once(':') {
                Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
                None => (text.as_ref(), ""),
            };
            match field {
                "data" => {
                    if (event.data.len() + value.len()) as u64 > MAX_MESSAGE {
                        return Err(io::Error::other("an SSE event is too large"));
                    }
                    event.data.push_str(value);
                    event.data.push('\n');
                    seen = true;
                }
                "event" => {
                    event.event = value.to_owned();
                    seen = true;
                }
                "id" if !value.contains('\0') => {
                    event.id = Some(value.to_owned());
                    seen = true;
                }
                "retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                    self.retry = value.parse().ok();
                }
                _ => {}
            }
        }
    }
}
