//! A loopback reverse proxy that adds a secret's credential to requests for
//! the hosts the owner allowed. The value never enters the agent's
//! processes, so it can't be printed or sent anywhere else.
//!
//! Each URL carries a signed secret ID and nonce,
//! `http://127.0.0.1:<port>/<id>.<nonce>.<signature>/<host>/`, and works only
//! while that secret is ready and its session runs. The port and signing
//! key stay in `<data>/secret-proxy.json` (0600), as the TypeScript server
//! kept them, so URLs an agent already has work across restarts.

use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;
use futures_util::StreamExt as _;
use hmac::{Hmac, Mac as _};
use laravel::http::client::reqwest;
use patterm_protocol::secrets::{InjectionPlace, SessionSecret};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use super::{Secrets, default_injection, host_allowed, latin1, normalise_host};

/// Request headers that belong to one hop, or that would let a caller steer
/// the upstream connection. Responses drop them too, with
/// `RESPONSE_HOP_HEADERS`; both directions also drop the headers their
/// `Connection` header names.
const HOP_HEADERS: [&str; 11] = [
    "host",
    "connection",
    "keep-alive",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "origin",
    "referer",
];

/// Response headers for the proxy's own hop, dropped besides `HOP_HEADERS`.
const RESPONSE_HOP_HEADERS: [&str; 1] = ["proxy-authenticate"];

/// The headers worth passing on: not the hop's own, nor those its
/// `Connection` header names.
fn end_to_end<'a>(
    headers: &'a HeaderMap,
    also: &'a [&'a str],
) -> impl Iterator<Item = (&'a HeaderName, &'a HeaderValue)> {
    let named: Vec<String> = headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .collect();
    headers.iter().filter(move |(name, _)| {
        let name = name.as_str();
        !HOP_HEADERS.contains(&name) && !also.contains(&name) && !named.iter().any(|n| n == name)
    })
}

/// When a secret stops working, in milliseconds; 0 without an expiry.
fn deadline_of(secret: &SessionSecret) -> i64 {
    secret
        .expires_at
        .as_deref()
        .and_then(|at| at.parse::<laravel::time::Timestamp>().ok())
        .map_or(0, |at| at.as_millisecond())
}

/// Sleeps until `deadline`.
async fn until(deadline: i64) {
    let left = deadline - laravel::time::Timestamp::now().as_millisecond();
    tokio::time::sleep(Duration::from_millis(u64::try_from(left).unwrap_or(0))).await;
}

type Chunk = Result<bytes::Bytes, axum::Error>;

#[derive(Default, Deserialize, Serialize)]
struct State {
    #[serde(default)]
    port: Option<serde_json::Value>,
    #[serde(default)]
    key: Option<String>,
}

/// Makes and checks proxy URLs.
#[derive(Clone)]
pub struct Signer {
    port: u16,
    key: Arc<[u8; 32]>,
}

impl Signer {
    /// A base URL that stands in for `https://<host>/`. Each one carries its
    /// own nonce.
    pub fn url(&self, secret_id: &str, host: &str) -> String {
        let nonce = BASE64URL.encode(rand::random::<[u8; 12]>());
        let payload = format!("{secret_id}.{nonce}");
        format!(
            "http://127.0.0.1:{}/{payload}.{}/{host}/",
            self.port,
            self.sign(&payload)
        )
    }

    fn sign(&self, payload: &str) -> String {
        let mut mac = <Hmac<sha2::Sha256>>::new_from_slice(self.key.as_slice())
            .expect("HMAC takes a key of any length");
        mac.update(payload.as_bytes());
        let mut signature = BASE64URL.encode(mac.finalize().into_bytes());
        signature.truncate(32);
        signature
    }

    fn verify(&self, payload: &str, signature: &str) -> bool {
        use subtle::ConstantTimeEq as _;
        let expected = self.sign(payload);
        expected.len() == signature.len()
            && bool::from(expected.as_bytes().ct_eq(signature.as_bytes()))
    }
}

/// The listening proxy. Dropping it doesn't stop it; call [`Proxy::stop`].
pub struct Proxy {
    stop: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    pub port: u16,
}

#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    #[error("the secrets proxy could not listen on 127.0.0.1")]
    Listen(#[source] std::io::Error),
    #[error("the secrets proxy could not save {path}")]
    Save {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl Proxy {
    /// Listens on the saved port, or a fresh one when another program took
    /// it while Patterm was stopped, and saves the port and key.
    pub async fn start(
        data_dir: &Path,
        secrets: laravel::container::Inject<Secrets>,
    ) -> Result<Self, ProxyError> {
        let path = data_dir.join("secret-proxy.json");
        let state = read_state(&path);
        let saved = state
            .port
            .as_ref()
            .and_then(serde_json::Value::as_u64)
            .and_then(|port| u16::try_from(port).ok())
            .unwrap_or(0);
        let key = state
            .key
            .as_deref()
            .and_then(decode_hex_key)
            .unwrap_or_else(rand::random);
        let listener = match bind(saved).await {
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse && saved != 0 => {
                bind(0).await
            }
            other => other,
        }
        .map_err(ProxyError::Listen)?;
        let port = listener.local_addr().map_err(ProxyError::Listen)?.port();
        save_state(&path, port, &key).map_err(|source| ProxyError::Save { path, source })?;
        let signer = Signer {
            port,
            key: Arc::new(key),
        };
        secrets.set_proxy(signer.clone());
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|error| ProxyError::Listen(std::io::Error::other(error)))?;
        let forwarder = Arc::new(Forwarder {
            signer,
            secrets,
            client,
        });
        let context = laravel::context::Context::current().ok_or_else(|| {
            ProxyError::Listen(std::io::Error::other(
                "the proxy starts in the application's context",
            ))
        })?;
        // axum serves each connection in a plain task, without Laravel's
        // context, so each request runs in it.
        let requests = context.clone();
        let router = axum::Router::new().fallback(move |request: Request| {
            let forwarder = Arc::clone(&forwarder);
            requests
                .clone()
                .scope(async move { forwarder.forward(request).await })
        });
        let (stop, mut stopped) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(context.scope(async move {
            let served = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = stopped.wait_for(|stop| *stop).await;
                })
                .await;
            if let Err(error) = served {
                tracing::warn!(%error, "the secrets proxy stopped");
            }
        }));
        tracing::info!(port, "the secrets proxy is listening");
        Ok(Self { stop, task, port })
    }

    pub async fn stop(self) {
        self.stop.send_replace(true);
        // Requests still uploading are cut off rather than waited for.
        let _ = tokio::time::timeout(Duration::from_secs(2), self.task).await;
    }
}

async fn bind(port: u16) -> std::io::Result<tokio::net::TcpListener> {
    tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await
}

/// The saved port and key, or none. A file that doesn't read is replaced,
/// with a warning.
fn read_state(path: &Path) -> State {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
            tracing::warn!(%error, "secret-proxy.json no longer reads; the proxy takes a new port and key");
            State::default()
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => State::default(),
        Err(error) => {
            tracing::warn!(%error, "secret-proxy.json could not be read; the proxy takes a new port and key");
            State::default()
        }
    }
}

fn save_state(path: &Path, port: u16, key: &[u8; 32]) -> std::io::Result<()> {
    let hex: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
    let text = serde_json::json!({ "port": port, "key": hex }).to_string();
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

fn decode_hex_key(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut key = [0; 32];
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(key)
}

struct Forwarder {
    signer: Signer,
    secrets: laravel::container::Inject<Secrets>,
    client: reqwest::Client,
}

fn fail(status: StatusCode, message: &str) -> Response {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain")
        .body(Body::from(format!("{message}\n")))
        .unwrap_or_default()
}

impl Forwarder {
    async fn forward(&self, request: Request) -> Response {
        static PATH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"^/([A-Za-z0-9_-]+)\.([A-Za-z0-9_-]+)\.([A-Za-z0-9_-]+)/([^/?#]+)(/[^#]*)?$",
            )
            .expect("proxy path pattern")
        });
        // No browser pages or DNS rebinding.
        let port = self.signer.port;
        let host_header = request
            .headers()
            .get("host")
            .and_then(|host| host.to_str().ok());
        if host_header != Some(&format!("127.0.0.1:{port}"))
            && host_header != Some(&format!("localhost:{port}"))
        {
            return fail(StatusCode::FORBIDDEN, "Forbidden");
        }
        if request.headers().contains_key("origin") {
            return fail(StatusCode::FORBIDDEN, "Browser requests are not allowed");
        }
        let target = if request.uri().scheme().is_some() {
            ""
        } else {
            request
                .uri()
                .path_and_query()
                .map_or("", |path| path.as_str())
        };
        let Some(found) = PATH.captures(target) else {
            return fail(
                StatusCode::NOT_FOUND,
                "Use the URL secret_run gives your command",
            );
        };
        let (id, nonce, signature) = (&found[1], &found[2], &found[3]);
        let rest = found.get(5).map_or("/", |rest| rest.as_str()).to_owned();
        let host = match percent_encoding::percent_decode_str(&found[4]).decode_utf8() {
            Ok(decoded) => match normalise_host(&decoded) {
                Ok(host) => host,
                Err(_) => return fail(StatusCode::BAD_REQUEST, "Invalid upstream host"),
            },
            Err(_) => return fail(StatusCode::BAD_REQUEST, "Invalid upstream host"),
        };
        if !self.signer.verify(&format!("{id}.{nonce}"), signature) {
            return fail(StatusCode::UNAUTHORIZED, "Invalid proxy URL");
        }
        let id = id.to_owned();
        let secrets = self.secrets.clone();
        let credential = secrets.proxy_credential(&id).await;
        let (secret, value) = match credential {
            Ok(credential) => credential,
            Err(error) => {
                let message = refusal_message(&error);
                return fail(StatusCode::FORBIDDEN, &message);
            }
        };
        if let Some(refused) = refused_host(&secret, &host) {
            return refused;
        }
        let (parts, body) = request.into_parts();
        // A request has a body only when it says how it is framed.
        let has_body = parts.headers.contains_key("content-length")
            || parts.headers.contains_key("transfer-encoding");
        let mut data = body.into_data_stream();
        let (first, secret, value) = if has_body {
            // The upstream request starts with its headers, credential
            // included, so it waits for the body to begin, and then for the
            // grant to be checked again: a stalled upload never reaches
            // the API with a credential that has since stopped working.
            let first = tokio::select! {
                chunk = data.next() => chunk,
                () = until(deadline_of(&secret)) => {
                    return fail(StatusCode::FORBIDDEN, "This secret expired");
                }
            };
            let (secret, value) = match secrets.proxy_credential(&id).await {
                Ok(credential) => credential,
                Err(error) => return fail(StatusCode::FORBIDDEN, &refusal_message(&error)),
            };
            if let Some(refused) = refused_host(&secret, &host) {
                return refused;
            }
            (first, secret, value)
        } else {
            (None, secret, value)
        };
        let upload = has_body.then(|| futures_util::stream::iter(first).chain(data));
        self.send(parts, upload, &secret, &value, &host, &rest)
            .await
    }

    async fn send(
        &self,
        parts: axum::http::request::Parts,
        upload: Option<impl futures_util::Stream<Item = Chunk> + Send + 'static>,
        secret: &SessionSecret,
        value: &str,
        host: &str,
        rest: &str,
    ) -> Response {
        static LOOPBACK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"^(localhost|127\.0\.0\.1|\[::1\])(:\d+)?$")
                .expect("loopback pattern")
        });
        // Local development servers speak plain HTTP; everything else needs TLS.
        let scheme = if LOOPBACK.is_match(host) {
            "http"
        } else {
            "https"
        };
        let Ok(mut target) = url::Url::parse(&format!("{scheme}://{host}{rest}")) else {
            return fail(StatusCode::BAD_REQUEST, "Invalid upstream URL");
        };
        let injection = secret.injection.clone().unwrap_or_else(default_injection);
        let credential = format!("{}{value}", injection.prefix);
        let mut headers = HeaderMap::new();
        for (name, header) in end_to_end(&parts.headers, &[]) {
            headers.append(name.clone(), header.clone());
        }
        match injection.place {
            InjectionPlace::Header => {
                let (Ok(name), Ok(header)) = (
                    HeaderName::from_bytes(injection.name.as_bytes()),
                    HeaderValue::from_bytes(&latin1(&credential)),
                ) else {
                    return fail(
                        StatusCode::BAD_GATEWAY,
                        "Patterm could not build the upstream request; check the secret's header settings",
                    );
                };
                headers.remove(&name);
                let mut header = header;
                header.set_sensitive(true);
                headers.insert(name, header);
            }
            InjectionPlace::Query => set_query(&mut target, &injection.name, &credential),
        }
        // A request still uploading when the secret expires must not finish.
        let finished = Arc::new(AtomicBool::new(false));
        let expired = Arc::new(Notify::new());
        let deadline = deadline_of(secret);
        let watch = {
            let (finished, expired) = (Arc::clone(&finished), Arc::clone(&expired));
            tokio::spawn(async move {
                until(deadline).await;
                if !finished.load(Ordering::Acquire) {
                    expired.notify_one();
                }
            })
        };
        let guard = AbortOnDrop(watch.abort_handle());
        let upload = if let Some(upload) = upload {
            // hyper stops reading a body once it has the bytes its
            // Content-Length declared, so the upload is finished when they
            // have all gone, or at the end of a chunked one.
            let declared = parts
                .headers
                .get("content-length")
                .and_then(|length| length.to_str().ok())
                .and_then(|length| length.trim().parse::<u64>().ok());
            if declared == Some(0) {
                finished.store(true, Ordering::Release);
            }
            let counted = Arc::clone(&finished);
            let mut sent: u64 = 0;
            let upload = upload.inspect(move |chunk| {
                if let Ok(bytes) = chunk {
                    sent += bytes.len() as u64;
                    if declared.is_some_and(|declared| sent >= declared) {
                        counted.store(true, Ordering::Release);
                    }
                }
            });
            let done = Arc::clone(&finished);
            let tail = futures_util::stream::once(async move {
                done.store(true, Ordering::Release);
            })
            .filter_map(|()| async { None::<Chunk> });
            reqwest::Body::wrap_stream(upload.chain(tail))
        } else {
            finished.store(true, Ordering::Release);
            reqwest::Body::from(Vec::new())
        };
        let sending = self
            .client
            .request(parts.method, target)
            .headers(headers)
            .body(upload)
            .send();
        let reply = tokio::select! {
            reply = sending => reply,
            () = expired.notified() => return fail(StatusCode::FORBIDDEN, "This secret expired"),
        };
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                return fail(
                    StatusCode::BAD_GATEWAY,
                    &format!("Patterm could not reach {host}: {}", error_text(error)),
                );
            }
        };
        let mut response = Response::builder().status(reply.status());
        for (name, header) in end_to_end(reply.headers(), &RESPONSE_HOP_HEADERS) {
            response = response.header(name, header);
        }
        let (sender, receiver) =
            tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(8);
        tokio::spawn(async move {
            // The expiry watch lasts as long as the response.
            let _guard = guard;
            let mut stream = reply.bytes_stream();
            loop {
                let item = tokio::select! {
                    chunk = stream.next() => match chunk {
                        Some(Ok(bytes)) => Ok(bytes),
                        Some(Err(error)) => Err(std::io::Error::other(error_text(error))),
                        None => return,
                    },
                    () = expired.notified() => Err(std::io::Error::other("This secret expired")),
                };
                let last = item.is_err();
                if sender.send(item).await.is_err() || last {
                    return;
                }
            }
        });
        let body = futures_util::stream::unfold(receiver, |mut receiver| async move {
            receiver.recv().await.map(|item| (item, receiver))
        });
        response.body(Body::from_stream(body)).unwrap_or_else(|_| {
            fail(
                StatusCode::BAD_GATEWAY,
                "Patterm could not read the upstream reply",
            )
        })
    }
}

/// A client error and its causes, without the URL, which may hold the
/// credential in its query.
fn error_text(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// The refusal for a host the owner didn't allow.
fn refused_host(secret: &SessionSecret, host: &str) -> Option<Response> {
    (!host_allowed(&secret.allowed_hosts, host)).then(|| {
        fail(
            StatusCode::FORBIDDEN,
            &format!(
                "The user allowed this secret only for {}",
                secret.allowed_hosts.join(", ")
            ),
        )
    })
}

fn refusal_message(error: &laravel::Error) -> String {
    let text = error.to_string();
    if text.is_empty() {
        "Forbidden".to_owned()
    } else {
        text
    }
}

/// `URLSearchParams.set`: the first `name` takes `value`, later ones go,
/// or it is appended.
fn set_query(target: &mut url::Url, name: &str, value: &str) {
    let mut pairs: Vec<(String, String)> = target
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    match pairs.iter().position(|(key, _)| key == name) {
        Some(at) => {
            pairs[at].1 = value.to_owned();
            let mut index = 0;
            pairs.retain(|(key, _)| {
                index += 1;
                index - 1 == at || key != name
            });
        }
        None => pairs.push((name.to_owned(), value.to_owned())),
    }
    target.query_pairs_mut().clear().extend_pairs(pairs);
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
