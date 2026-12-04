//! The MCP HTTP proxy against an in-process upstream and a mock
//! [`Upstream`], on throwaway loopback ports and temporary state files with
//! synthetic data.

#![expect(clippy::unwrap_used, reason = "tests")]

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::response::Response;
use futures_util::StreamExt as _;
use patterm_server::mcp::external::proxy::{
    AUTHORIZATION_HEADER, Endpoint, McpHttpProxy, STATE_FILE, Upstream,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

const IDENTITY: &str = "identity-synthetic";

/// The upstream MCP server: one route per behaviour.
struct MockServer {
    base: String,
    hits: Arc<AtomicUsize>,
    /// Signalled when a client leaves the `/sse` stream.
    left: Arc<Notify>,
}

impl MockServer {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let left = Arc::new(Notify::new());
        let (counted, notify) = (Arc::clone(&hits), Arc::clone(&left));
        let router = axum::Router::new().fallback(move |request: Request| {
            let (hits, left) = (Arc::clone(&counted), Arc::clone(&notify));
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                upstream(request, left).await
            }
        });
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { base, hits, left }
    }
}

async fn upstream(request: Request, left: Arc<Notify>) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().to_string();
    let headers: BTreeMap<String, String> = request
        .headers()
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
        .collect();
    let body = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap();
    let status = |code: u16| {
        Response::builder()
            .status(code)
            .body(Body::from("upstream says no"))
            .unwrap()
    };
    match path.as_str() {
        "/echo" => Response::builder()
            .header("content-type", "application/json")
            .header("mcp-session-id", "session-upstream")
            .header("cache-control", "no-store")
            .header("x-private", "not-forwarded")
            .body(Body::from(
                json!({
                    "method": method,
                    "headers": headers,
                    "body": String::from_utf8(body.to_vec()).unwrap(),
                })
                .to_string(),
            ))
            .unwrap(),
        "/auth"
            if headers.get("authorization").map(String::as_str)
                == Some("Bearer fresh-synthetic") =>
        {
            Response::new(Body::from("authorised"))
        }
        "/auth" => status(401),
        "/forbidden" => status(403),
        "/redirect" => Response::builder()
            .status(307)
            .header("location", "/echo")
            .body(Body::empty())
            .unwrap(),
        "/sse" => {
            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(1);
            tx.send(Ok(Bytes::from_static(b"data: one\n\n")))
                .await
                .unwrap();
            // The stream stays open until the proxy drops it.
            tokio::spawn(async move {
                tx.closed().await;
                left.notify_one();
            });
            let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|chunk| (chunk, rx))
            });
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(stream))
                .unwrap()
        }
        _ => status(404),
    }
}

/// Patterm's side: each server ID picks an upstream route.
struct MockUpstream {
    base: String,
    lookups: Mutex<Vec<(String, String, Option<String>)>>,
}

#[async_trait]
impl Upstream for MockUpstream {
    async fn authorize(&self, server_id: &str, _identity: &str) -> Result<(), String> {
        if server_id == "refused" {
            return Err("not for this agent".to_owned());
        }
        Ok(())
    }

    async fn endpoint(
        &self,
        server_id: &str,
        identity: &str,
        rejected: Option<&str>,
    ) -> Result<Endpoint, String> {
        self.lookups.lock().unwrap().push((
            server_id.to_owned(),
            identity.to_owned(),
            rejected.map(str::to_owned),
        ));
        let bearer = |token: &str| vec![("Authorization".to_owned(), format!("Bearer {token}"))];
        let (path, headers) = match server_id {
            "refresh" => (
                "/auth",
                bearer(if rejected.is_some() {
                    "fresh-synthetic"
                } else {
                    "stale-synthetic"
                }),
            ),
            "unchanged" => ("/auth", bearer("stale-synthetic")),
            "forbidden" => ("/forbidden", Vec::new()),
            "redirect" => ("/redirect", Vec::new()),
            "sse" => ("/sse", Vec::new()),
            "missing" => return Err("no such server".to_owned()),
            _ => (
                "/echo",
                vec![
                    (
                        "Authorization".to_owned(),
                        "Bearer token-synthetic".to_owned(),
                    ),
                    ("Accept".to_owned(), "application/json".to_owned()),
                    ("X-Static".to_owned(), "static-synthetic".to_owned()),
                ],
            ),
        };
        Ok(Endpoint {
            url: format!("{}{path}", self.base),
            headers,
        })
    }
}

struct Fixture {
    upstream: MockServer,
    mock: Arc<MockUpstream>,
    proxy: McpHttpProxy,
    client: reqwest::Client,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let upstream = MockServer::start().await;
        let mock = Arc::new(MockUpstream {
            base: upstream.base.clone(),
            lookups: Mutex::default(),
        });
        let proxy = McpHttpProxy::start(&dir.path().join(STATE_FILE), mock.clone())
            .await
            .unwrap();
        Self {
            upstream,
            mock,
            proxy,
            client: reqwest::Client::new(),
            _dir: dir,
        }
    }

    async fn credential(&self, server: &str) -> String {
        let headers = self.proxy.proxy_headers(server, IDENTITY).await.unwrap();
        headers[AUTHORIZATION_HEADER].clone()
    }

    async fn post(&self, server: &str, body: impl Into<reqwest::Body>) -> reqwest::Response {
        self.client
            .post(self.proxy.server_url(server))
            .header(AUTHORIZATION_HEADER, self.credential(server).await)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap()
    }
}

/// One raw HTTP/1.1 exchange's status, for requests a client library
/// would tidy up.
async fn raw_status(proxy: &McpHttpProxy, request: String) -> u16 {
    let address = proxy.url().trim_start_matches("http://").to_owned();
    tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response.split_whitespace().nth(1).unwrap().parse().unwrap()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn refuses_other_hosts_origins_and_methods() {
    let fixture = Fixture::start().await;
    let host = fixture.proxy.url().trim_start_matches("http://").to_owned();
    let credential = fixture.credential("echo").await;
    let request = |host: &str, extra: &str, method: &str| {
        format!(
            "{method} /echo HTTP/1.1\r\nHost: {host}\r\n{AUTHORIZATION_HEADER}: {credential}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n"
        )
    };
    let port = &host["127.0.0.1:".len()..];
    let checks = [
        (request(&host, "", "POST"), 200),
        (request(&format!("localhost:{port}"), "", "POST"), 403),
        (request(&format!("evil.example:{port}"), "", "POST"), 403),
        (request(&host, "Origin: http://127.0.0.1\r\n", "POST"), 403),
        (request(&host, "", "PUT"), 405),
    ];
    for (request, expected) in checks {
        assert_eq!(raw_status(&fixture.proxy, request).await, expected);
    }
}

#[tokio::test]
async fn refuses_bad_credentials_and_other_routes() {
    let fixture = Fixture::start().await;
    let send = |server: &str, credential: Option<String>| {
        let mut request = fixture.client.post(fixture.proxy.server_url(server));
        if let Some(credential) = credential {
            request = request.header(AUTHORIZATION_HEADER, credential);
        }
        request.send()
    };
    assert_eq!(send("echo", None).await.unwrap().status(), 401);
    let good = fixture.credential("echo").await;
    let tampered = format!("{}A", &good[..good.len() - 1]);
    let tampered = if tampered == good {
        format!("{}B", &good[..good.len() - 1])
    } else {
        tampered
    };
    assert_eq!(send("echo", Some(tampered)).await.unwrap().status(), 401);
    assert_eq!(
        send("echo", Some(good.replace("Bearer ", "Basic ")))
            .await
            .unwrap()
            .status(),
        401
    );
    // A valid credential only opens its own server's route.
    assert_eq!(
        send("other", Some(good.clone())).await.unwrap().status(),
        403
    );
    assert_eq!(send("echo", Some(good)).await.unwrap().status(), 200);
    // A refused agent gets no credential.
    assert!(
        fixture
            .proxy
            .proxy_headers("refused", IDENTITY)
            .await
            .is_err()
    );
    assert!(fixture.proxy.proxy_headers("echo", "").await.is_err());
}

#[tokio::test]
async fn signs_routes_as_typescript_did() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join(STATE_FILE);
    let secret = "0123456789abcdef".repeat(4);
    std::fs::write(&state, json!({ "port": 0, "secret": secret }).to_string()).unwrap();
    let mock = Arc::new(MockUpstream {
        base: String::new(),
        lookups: Mutex::default(),
    });
    let proxy = McpHttpProxy::start(&state, mock).await.unwrap();
    let headers = proxy
        .proxy_headers("server-synthetic", IDENTITY)
        .await
        .unwrap();
    // From Node: the TypeScript service's payload and createHmac signature.
    assert_eq!(
        headers[AUTHORIZATION_HEADER],
        "Bearer eyJzZXJ2ZXIiOiJzZXJ2ZXItc3ludGhldGljIiwiaWRlbnRpdHkiOiJpZGVudGl0eS1zeW50aGV0aWMifQ.gdM77krGQNWbulzIR4FyFQNZm2UJkaAlA2tev_YTXNY"
    );
    // encodeURIComponent's escaping.
    assert!(
        proxy
            .server_url("srv/ünï (x)!*~")
            .ends_with("/srv%2F%C3%BCn%C3%AF%20(x)!*~")
    );
    proxy.stop().await;
}

#[tokio::test]
async fn forwards_selected_headers_and_the_body() {
    let fixture = Fixture::start().await;
    let response = fixture
        .client
        .post(fixture.proxy.server_url("echo"))
        .header(AUTHORIZATION_HEADER, fixture.credential("echo").await)
        .header("accept", "text/event-stream")
        .header("content-type", "application/json")
        .header("mcp-session-id", "session-client")
        .header("mcp-protocol-version", "2025-11-25")
        .header("last-event-id", "event-7")
        .header("authorization", "Bearer from-the-harness")
        .header("x-other", "dropped")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let headers = response.headers().clone();
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(headers["mcp-session-id"], "session-upstream");
    assert_eq!(headers["cache-control"], "no-store");
    assert!(headers.get("x-private").is_none());
    let echoed: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    let seen = &echoed["headers"];
    assert_eq!(echoed["method"], "POST");
    assert_eq!(
        echoed["body"],
        r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#
    );
    // Patterm's headers win over the harness's.
    assert_eq!(seen["authorization"], "Bearer token-synthetic");
    assert_eq!(seen["accept"], "application/json");
    assert_eq!(seen["x-static"], "static-synthetic");
    assert_eq!(seen["content-type"], "application/json");
    assert_eq!(seen["mcp-session-id"], "session-client");
    assert_eq!(seen["mcp-protocol-version"], "2025-11-25");
    assert_eq!(seen["last-event-id"], "event-7");
    assert!(seen.get("x-other").is_none());
    assert!(
        seen.get(AUTHORIZATION_HEADER.to_ascii_lowercase())
            .is_none()
    );
    assert_eq!(
        *fixture.mock.lookups.lock().unwrap(),
        vec![("echo".to_owned(), IDENTITY.to_owned(), None)]
    );

    // GET and DELETE carry no body.
    for method in [reqwest::Method::GET, reqwest::Method::DELETE] {
        let response = fixture
            .client
            .request(method.clone(), fixture.proxy.server_url("echo"))
            .header(AUTHORIZATION_HEADER, fixture.credential("echo").await)
            .send()
            .await
            .unwrap();
        let echoed: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        assert_eq!(echoed["method"], method.as_str());
        assert_eq!(echoed["body"], "");
    }
}

#[tokio::test]
async fn caps_the_request_body() {
    let fixture = Fixture::start().await;
    let at_limit = fixture.post("echo", vec![b' '; 8 * 1024 * 1024]).await;
    assert_eq!(at_limit.status(), 200);
    let over = fixture.post("echo", vec![b' '; 8 * 1024 * 1024 + 1]).await;
    assert_eq!(over.status(), 413);
}

#[tokio::test]
async fn streams_and_cancels_when_the_client_leaves() {
    let fixture = Fixture::start().await;
    let response = fixture
        .client
        .get(fixture.proxy.server_url("sse"))
        .header(AUTHORIZATION_HEADER, fixture.credential("sse").await)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut stream = response.bytes_stream();
    // The first event arrives while the upstream stream is still open.
    let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.as_ref(), b"data: one\n\n");
    drop(stream);
    tokio::time::timeout(Duration::from_secs(5), fixture.upstream.left.notified())
        .await
        .expect("the upstream stream closed when the client left");
}

#[tokio::test]
async fn refuses_redirects() {
    let fixture = Fixture::start().await;
    assert_eq!(fixture.post("redirect", "{}").await.status(), 502);
    assert_eq!(fixture.upstream.hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn retries_once_with_a_refreshed_bearer() {
    let fixture = Fixture::start().await;
    let response = fixture.post("refresh", "{}").await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.unwrap(), "authorised");
    assert_eq!(fixture.upstream.hits.load(Ordering::SeqCst), 2);
    let lookups = fixture.mock.lookups.lock().unwrap().clone();
    assert_eq!(
        lookups,
        vec![
            ("refresh".to_owned(), IDENTITY.to_owned(), None),
            (
                "refresh".to_owned(),
                IDENTITY.to_owned(),
                Some("stale-synthetic".to_owned())
            ),
        ]
    );
}

#[tokio::test]
async fn turns_upstream_auth_failures_into_502() {
    let fixture = Fixture::start().await;
    let unchanged = fixture.post("unchanged", "{}").await;
    assert_eq!(unchanged.status(), 502);
    assert!(
        unchanged
            .text()
            .await
            .unwrap()
            .contains("Patterm MCP settings")
    );
    // The bearer didn't change, so no second attempt.
    assert_eq!(fixture.upstream.hits.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.post("forbidden", "{}").await.status(), 502);
    assert_eq!(fixture.post("missing", "{}").await.status(), 502);
}

#[tokio::test]
async fn keeps_its_port_and_secret_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join(STATE_FILE);
    let mock = || {
        Arc::new(MockUpstream {
            base: String::new(),
            lookups: Mutex::default(),
        })
    };
    let first = McpHttpProxy::start(&state, mock()).await.unwrap();
    let credential = first.proxy_headers("echo", IDENTITY).await.unwrap();
    let url = first.url();
    first.stop().await;
    let saved = read_state(&state);
    assert_mode(&state);

    let second = McpHttpProxy::start(&state, mock()).await.unwrap();
    assert_eq!(second.url(), url);
    assert_eq!(read_state(&state), saved);
    assert_eq!(
        second.proxy_headers("echo", IDENTITY).await.unwrap(),
        credential
    );
    let port = url.rsplit(':').next().unwrap().parse::<u64>().unwrap();
    assert_eq!(saved["port"], port);
    assert_eq!(saved.as_object().unwrap().len(), 2);
    second.stop().await;
}

fn read_state(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn assert_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}
