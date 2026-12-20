//! Reaching the daemon: verified discovery, HTTP with its retry and
//! uncertainty rules, and the `opencode api` CLI for bodiless requests when
//! no daemon is usable.

use std::error::Error as _;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::time::Duration;

use base64::Engine as _;
use http_body_util::{BodyExt as _, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST};
use hyper::{Method, Request, Response, StatusCode, Uri};
use hyper_util::rt::TokioIo;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
use tokio::io::AsyncReadExt as _;
use tokio::net::TcpStream;

use super::{OpenCodeError, Shared, text};

// A native message listing echoes admitted base64 attachment content, so the
// bound must cover realistic uploads (10 MiB raw is about 13.4 MiB base64).
pub(super) const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
// Generated summary text is capped at the documented 16 KiB after decoding.
// A JSON escape can expand one byte to six (`\u0001`), so the envelope keeps
// room for any text at that cap plus the object around it.
const SUMMARY_TEXT_BYTES: usize = 16 * 1024;
const SUMMARY_ENVELOPE_BYTES: usize = 6 * SUMMARY_TEXT_BYTES + 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

const FAILED: &str = "OpenCode command failed; check the shared server and CLI version";
// The request may have reached the daemon; never echo request details.
const UNREACHED: &str = "OpenCode service request failed; check the shared server";
const TOO_LARGE: &str =
    "OpenCode response exceeded the capture limit; check delivery before resending.";

// What JavaScript's encodeURIComponent leaves alone.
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
// What a form-encoded query value leaves alone.
const QUERY: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'*')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_');

pub(super) fn component(value: &str) -> String {
    utf8_percent_encode(value, COMPONENT).to_string()
}

/// The `location[directory]` query OpenCode scopes directory routes by.
pub(super) fn location(cwd: &std::path::Path) -> String {
    let directory = utf8_percent_encode(&cwd.to_string_lossy(), QUERY)
        .to_string()
        .replace("%20", "+");
    format!("location%5Bdirectory%5D={directory}")
}

/// Where the CLI runs when it stands in for the daemon.
#[derive(Debug, Clone)]
pub(super) struct Cli {
    pub executable: PathBuf,
    pub cwd: PathBuf,
}

#[derive(Clone)]
pub(super) struct Daemon {
    address: String,
    auth: String,
    epoch: u64,
}

// Why an exchange with the daemon produced no response.
enum Failure {
    // Nothing was sent, so the caller may rediscover and retry.
    Refused,
    Unauthorized,
    // The daemon closed the connection, as a restart does.
    Closed,
    TooLarge,
    Other,
}

// The daemon behind a registration is gone or has a new credential. Raised
// only when the request cannot have run, or is a read that is safe to
// repeat, so the caller may rediscover and retry.
enum Attempt {
    Stale,
    Failed(OpenCodeError),
}

impl Shared {
    /// Calls the verified daemon over HTTP exactly as `opencode api` does
    /// (same route, Basic credential and JSON body), without a CLI process
    /// per request.
    pub(super) async fn api(
        &self,
        cli: &Cli,
        method: Method,
        route: &str,
        body: Option<Value>,
    ) -> Result<Value, OpenCodeError> {
        self.send(cli, method, route, &mut || Ok(body.clone()))
            .await
    }

    pub(super) async fn get(&self, cli: &Cli, route: &str) -> Result<Value, OpenCodeError> {
        self.api(cli, Method::GET, route, None).await
    }

    /// `body` runs just before each attempt to send, so a caller can refuse
    /// at the last moment or send what is current then.
    pub(super) async fn send(
        &self,
        cli: &Cli,
        method: Method,
        route: &str,
        body: &mut (dyn FnMut() -> Result<Option<Value>, OpenCodeError> + Send),
    ) -> Result<Value, OpenCodeError> {
        let mut unavailable =
            "OpenCode background service is unavailable; check the shared server".to_owned();
        // A refused connection or rejected credential happens before the
        // request runs, so it rediscovers and retries once; a dropped
        // connection does the same for reads only.
        for _ in 0..2 {
            let daemon = match self.daemon().await {
                Ok(daemon) => daemon,
                Err(error) => {
                    unavailable = error.to_string();
                    break;
                }
            };
            let payload = body()?;
            match self.exchange(&daemon, &method, route, payload).await {
                Ok(value) => return Ok(value),
                Err(Attempt::Failed(error)) => return Err(error),
                Err(Attempt::Stale) => self.forget(Some(&daemon)).await,
            }
        }
        // `opencode api` takes a body only as an argument, where `ps` shows
        // it, and bodies carry prompts, context, memory and the bridge
        // credential. So the CLI stands in for bodiless requests alone; one
        // with a body was never sent.
        match body()? {
            None => self.cli_api(cli, &method, route).await,
            Some(_) => Err(OpenCodeError::definitive(unavailable)),
        }
    }

    /// The CLI discovers the background service from its state-directory
    /// registration. Read the same file, require a loopback or Tailscale URL,
    /// and verify the registration against the daemon's own identity report.
    pub(super) async fn daemon(&self) -> Result<Daemon, OpenCodeError> {
        let mut discovery = self.discovery.lock().await;
        if let Some(daemon) = &*discovery {
            return Ok(daemon.clone());
        }
        let daemon = self.discover().await?;
        *discovery = Some(daemon.clone());
        Ok(daemon)
    }

    /// Drops a registration that proved stale, or whichever is held.
    pub(super) async fn forget(&self, stale: Option<&Daemon>) {
        let mut discovery = self.discovery.lock().await;
        if stale.is_none_or(|stale| {
            discovery
                .as_ref()
                .is_some_and(|held| held.epoch == stale.epoch)
        }) {
            *discovery = None;
        }
    }

    async fn discover(&self) -> Result<Daemon, OpenCodeError> {
        let path = self.config.state_home.join("opencode").join("service.json");
        let registration = tokio::fs::read(&path)
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .ok_or_else(|| {
                OpenCodeError::refused(
                    "OpenCode background service was not found; start it with `opencode service start`",
                )
            })?;
        let invalid =
            || OpenCodeError::refused("OpenCode background service registration is invalid");
        let base = text(&registration, "url").ok_or_else(invalid)?;
        let password = text(&registration, "password").ok_or_else(invalid)?;
        let pid = registration
            .get("pid")
            .and_then(Value::as_i64)
            .filter(|pid| *pid != 0)
            .ok_or_else(invalid)?;
        let version = text(&registration, "version");
        let uri: Uri = base.parse().map_err(|_| invalid())?;
        let host = uri
            .host()
            .filter(|host| daemon_host(host))
            .ok_or_else(invalid)?;
        if uri.scheme_str() != Some("http") {
            return Err(invalid());
        }
        let credential =
            base64::engine::general_purpose::STANDARD.encode(format!("opencode:{password}"));
        let daemon = Daemon {
            address: format!("{host}:{}", uri.port_u16().unwrap_or(80)),
            auth: format!("Basic {credential}"),
            epoch: self.epoch.fetch_add(1, Ordering::SeqCst) + 1,
        };
        let failed = |status: Option<StatusCode>| {
            OpenCodeError::refused(match status {
                Some(status) => {
                    format!("OpenCode service request failed ({})", status.as_u16())
                }
                None => "OpenCode background service did not answer".into(),
            })
        };
        let check = async {
            let response = open(&daemon, &Method::GET, "/api/info", None, false).await?;
            let status = response.status();
            Ok::<_, Failure>((
                status,
                read(response.into_body(), MAX_RESPONSE_BYTES).await?,
            ))
        };
        let (status, bytes) = tokio::time::timeout(DISCOVERY_TIMEOUT, check)
            .await
            .map_err(|_| failed(None))?
            .map_err(|_| failed(None))?;
        if !status.is_success() {
            return Err(failed(Some(status)));
        }
        let identity = serde_json::from_slice::<Value>(&bytes).map_err(|_| failed(None))?;
        if identity.get("healthy") == Some(&Value::Bool(false))
            || identity.get("pid").and_then(Value::as_i64) != Some(pid)
            || version.is_some_and(|version| text(&identity, "version") != Some(version))
        {
            return Err(OpenCodeError::refused(
                "OpenCode background service identity check failed",
            ));
        }
        Ok(daemon)
    }

    async fn exchange(
        &self,
        daemon: &Daemon,
        method: &Method,
        route: &str,
        body: Option<Value>,
    ) -> Result<Value, Attempt> {
        let payload = body.map(|body| body.to_string());
        let uncertain = |message| Attempt::Failed(OpenCodeError::uncertain(message));
        let (status, bytes) =
            match request(daemon, method, route, payload, MAX_RESPONSE_BYTES).await {
                Ok(answer) => answer,
                Err(Failure::Refused | Failure::Unauthorized) => return Err(Attempt::Stale),
                // A restarted daemon closes its connections. A read is safe to
                // repeat; a write may have run, so it stays uncertain after
                // rediscovery.
                Err(Failure::Closed) if method == Method::GET => return Err(Attempt::Stale),
                Err(Failure::Closed) => {
                    self.forget(Some(daemon)).await;
                    return Err(uncertain(UNREACHED));
                }
                Err(Failure::TooLarge) => return Err(uncertain(TOO_LARGE)),
                Err(Failure::Other) => return Err(uncertain(UNREACHED)),
            };
        let text = String::from_utf8_lossy(&bytes);
        if !status.is_success() {
            return Err(Attempt::Failed(OpenCodeError::Command {
                message: server_error_message(&text).unwrap_or_else(|| FAILED.into()),
                status: Some(status.as_u16()),
                definitive: false,
            }));
        }
        parse(&text).map_err(Attempt::Failed)
    }

    /// Stateless text generation, which only the daemon serves. None when no
    /// daemon can be used or it has no such route.
    pub(super) async fn generate(&self, payload: Value) -> Result<Option<String>, OpenCodeError> {
        let failed = || {
            OpenCodeError::refused(
                "Summary failed. Update OpenCode and check its OpenAI login and model access.",
            )
        };
        let too_large = || OpenCodeError::refused("Summary output exceeded the limit.");
        for _ in 0..2 {
            let Ok(daemon) = self.daemon().await else {
                return Ok(None);
            };
            let payload = Some(payload.to_string());
            let (status, bytes) = match request(
                &daemon,
                &Method::POST,
                "/api/generate",
                payload,
                SUMMARY_ENVELOPE_BYTES,
            )
            .await
            {
                Ok(answer) => answer,
                Err(Failure::TooLarge) => return Err(too_large()),
                Err(failure) => {
                    self.forget(Some(&daemon)).await;
                    if matches!(failure, Failure::Refused | Failure::Unauthorized) {
                        continue;
                    }
                    return Ok(None);
                }
            };
            if matches!(
                status,
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            ) {
                return Ok(None);
            }
            let envelope = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .filter(|_| status.is_success());
            let Some(text) = envelope
                .as_ref()
                .and_then(|envelope| envelope["data"]["text"].as_str())
            else {
                return Err(failed());
            };
            if text.len() > SUMMARY_TEXT_BYTES {
                return Err(too_large());
            }
            return Ok(Some(text.to_owned()));
        }
        Ok(None)
    }

    /// Opens the daemon's event stream, forgetting a registration the
    /// attempt shows is stale.
    pub(super) async fn open_events(&self) -> Result<Incoming, OpenCodeError> {
        let daemon = self.daemon().await?;
        let opened = tokio::time::timeout(
            REQUEST_TIMEOUT,
            open(&daemon, &Method::GET, "/api/event", None, true),
        )
        .await;
        let failed = |status: Option<StatusCode>| {
            OpenCodeError::refused(match status {
                Some(status) => format!("OpenCode event stream failed ({})", status.as_u16()),
                None => "OpenCode event stream could not be opened".into(),
            })
        };
        match opened {
            Ok(Ok(response)) if response.status().is_success() => Ok(response.into_body()),
            Ok(Ok(response)) => {
                if response.status() == StatusCode::UNAUTHORIZED {
                    self.forget(Some(&daemon)).await;
                }
                Err(failed(Some(response.status())))
            }
            Ok(Err(Failure::Refused | Failure::Closed)) => {
                self.forget(Some(&daemon)).await;
                Err(failed(None))
            }
            Ok(Err(_)) | Err(_) => Err(failed(None)),
        }
    }

    async fn cli_api(
        &self,
        cli: &Cli,
        method: &Method,
        route: &str,
    ) -> Result<Value, OpenCodeError> {
        let args = ["api".to_owned(), method.to_string(), route.to_owned()];
        parse(&self.run_cli(cli, &args).await?)
    }

    /// Runs the CLI and returns its stdout. Nothing private goes in `args`.
    /// Errors never carry raw output, which can echo an upstream config.
    pub(super) async fn run_cli(
        &self,
        cli: &Cli,
        args: &[String],
    ) -> Result<String, OpenCodeError> {
        let mut command = patterm_platform::command::command(
            &cli.executable,
            self.config.env.iter().map(|(key, value)| (key, value)),
        );
        command
            .args(args)
            .current_dir(&cli.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| match error.kind() {
            // These happen before the CLI starts.
            ErrorKind::NotFound
            | ErrorKind::PermissionDenied
            | ErrorKind::ArgumentListTooLong
            // Windows calls a command line over its limit a bad filename.
            | ErrorKind::InvalidFilename => {
                OpenCodeError::definitive(
                    "OpenCode could not start the native CLI; check the executable and permissions.",
                )
            }
            _ => OpenCodeError::uncertain(FAILED),
        })?;
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(OpenCodeError::uncertain(FAILED));
        };
        let run = async {
            let (stdout, stderr) = tokio::join!(capture(stdout), capture(stderr));
            (stdout, stderr, child.wait().await)
        };
        let Ok((stdout, stderr, status)) = tokio::time::timeout(REQUEST_TIMEOUT, run).await else {
            return Err(OpenCodeError::uncertain(FAILED));
        };
        let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
            // The CLI ran and may already have admitted the request; the
            // reply simply exceeded the bounded capture.
            return Err(OpenCodeError::uncertain(TOO_LARGE));
        };
        if status.is_ok_and(|status| status.success()) {
            return Ok(stdout);
        }
        // Only the HTTP status and a tagged error's message are surfaced.
        let output = format!("{stdout}\n{stderr}");
        Err(OpenCodeError::Command {
            message: server_error_message(&output).unwrap_or_else(|| FAILED.into()),
            status: http_status(&output),
            definitive: false,
        })
    }
}

async fn open(
    daemon: &Daemon,
    method: &Method,
    route: &str,
    payload: Option<String>,
    events: bool,
) -> Result<Response<Incoming>, Failure> {
    let mut request = Request::builder()
        .method(method)
        .uri(route)
        .header(HOST, &daemon.address)
        .header(AUTHORIZATION, &daemon.auth);
    if events {
        request = request.header(ACCEPT, "text/event-stream");
    }
    if payload.is_some() {
        request = request.header(CONTENT_TYPE, "application/json");
    }
    let request = request
        .body(Full::new(Bytes::from(payload.unwrap_or_default())))
        .map_err(|_| Failure::Other)?;
    let stream = TcpStream::connect(&daemon.address)
        .await
        .map_err(|error| match error.kind() {
            ErrorKind::ConnectionRefused => Failure::Refused,
            _ => Failure::Other,
        })?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|error| failure(&error))?;
    // Ends with the response body, or when the body is dropped.
    tokio::spawn(connection);
    sender
        .send_request(request)
        .await
        .map_err(|error| failure(&error))
}

// One request and its whole response, within the request timeout.
async fn request(
    daemon: &Daemon,
    method: &Method,
    route: &str,
    payload: Option<String>,
    limit: usize,
) -> Result<(StatusCode, Vec<u8>), Failure> {
    let exchange = async {
        let response = open(daemon, method, route, payload, false).await?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            return Err(Failure::Unauthorized);
        }
        Ok((status, read(response.into_body(), limit).await?))
    };
    tokio::time::timeout(REQUEST_TIMEOUT, exchange)
        .await
        .unwrap_or(Err(Failure::Other))
}

async fn read(mut body: Incoming, limit: usize) -> Result<Vec<u8>, Failure> {
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|error| failure(&error))?;
        if let Some(data) = frame.data_ref() {
            if bytes.len() + data.len() > limit {
                return Err(Failure::TooLarge);
            }
            bytes.extend_from_slice(data);
        }
    }
    Ok(bytes)
}

fn failure(error: &hyper::Error) -> Failure {
    let reset = std::iter::successors(error.source(), |&source| source.source()).any(|source| {
        source
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| {
                matches!(
                    error.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof
                )
            })
    });
    if reset || error.is_incomplete_message() || error.is_canceled() || error.is_closed() {
        Failure::Closed
    } else {
        Failure::Other
    }
}

// None when the stream ran past the capture bound.
async fn capture(stream: impl tokio::io::AsyncRead + Unpin) -> Option<String> {
    let mut bytes = Vec::new();
    let _ = stream
        .take(MAX_RESPONSE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await;
    (bytes.len() <= MAX_RESPONSE_BYTES).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

fn parse(text: &str) -> Result<Value, OpenCodeError> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text)
        .map_err(|_| OpenCodeError::refused("OpenCode returned an invalid API response"))
}

// Loopback, or a Tailscale address (100.64.0.0/10 or fd7a:115c:a1e0::/48)
// for a service shared on the owner's tailnet.
fn daemon_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if ["127.0.0.1", "localhost", "[::1]"].contains(&host.as_str())
        || host.starts_with("[fd7a:115c:a1e0:")
    {
        return true;
    }
    let octets: Vec<u8> = host
        .split('.')
        .filter(|octet| octet.len() <= 3 && octet.bytes().all(|byte| byte.is_ascii_digit()))
        .filter_map(|octet| octet.parse().ok())
        .collect();
    host.split('.').count() == 4
        && octets.len() == 4
        && octets[0] == 100
        && (64..=127).contains(&octets[1])
}

// Native error envelopes carry a user-facing message. Only the message of a
// tagged error body is surfaced; raw CLI output can echo request argv.
fn server_error_message(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let line = line.trim();
        if !line.starts_with('{') {
            return None;
        }
        let body = serde_json::from_str::<Value>(line).ok()?;
        body.get("_tag")?.as_str()?;
        let message = body.get("message")?.as_str()?;
        (message.chars().count() <= 500).then(|| message.to_owned())
    })
}

// The CLI prints the daemon's answer as `HTTP <status>`.
fn http_status(output: &str) -> Option<u16> {
    output.match_indices("HTTP ").find_map(|(index, marker)| {
        let digits = output.get(index + marker.len()..index + marker.len() + 3)?;
        digits
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| digits.parse().ok())?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_and_tailnet_hosts_are_daemons() {
        for host in [
            "127.0.0.1",
            "localhost",
            "[::1]",
            "100.64.0.1",
            "100.127.255.254",
            "[FD7A:115C:A1E0::1]",
        ] {
            assert!(daemon_host(host), "{host}");
        }
        for host in [
            "100.63.0.1",
            "100.128.0.1",
            "10.0.0.1",
            "example.com",
            "100.64.0",
            "100.64.0.1.2",
            "100.64.0.999",
            "[fd7b::1]",
        ] {
            assert!(!daemon_host(host), "{host}");
        }
    }

    #[test]
    fn errors_surface_only_tagged_messages_and_the_status() {
        let output = "noise --data {\"secret\":1}\n{\"_tag\":\"FormInvalidAnswerError\",\"message\":\"count must be positive\"}\nHTTP 400 Bad Request";
        assert_eq!(
            server_error_message(output).as_deref(),
            Some("count must be positive")
        );
        assert_eq!(http_status(output), Some(400));
        assert_eq!(server_error_message("{\"message\":\"untagged\"}"), None);
        assert_eq!(http_status("HTTP error"), None);
    }

    #[test]
    fn routes_encode_as_the_native_clients_do() {
        assert_eq!(component("msg_a/b c"), "msg_a%2Fb%20c");
        assert_eq!(
            location(std::path::Path::new("/tmp/a b/~c")),
            "location%5Bdirectory%5D=%2Ftmp%2Fa+b%2F%7Ec"
        );
    }
}
