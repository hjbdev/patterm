//! Contract tests: sign-in stays byte-compatible with the TypeScript server,
//! settings round-trip as the client expects, and the `/api/events` socket
//! keeps its lanes, control gate and bounds. Projects, folder listing and the
//! workbench round-trip as the client expects, and the server refuses work
//! past its request bounds. MCP tools answer agents as the TypeScript
//! server's did, notifications round-trip as the client reads them, and
//! status labels and app search round-trip.
//!
//! The hash golden came from the TypeScript server's `ServerAccess`, run
//! under Node 26:
//! `hashPassword("correct horse ﬁ")`, then `signIn("correct horse fi")` with
//! the clock at 1700000000000.

#![expect(clippy::unwrap_used, reason = "test fixtures must succeed")]

use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;
use patterm_history::SummaryMask;
use patterm_protocol::remote::{RemoteAccess, RemoteAccessMode};
use patterm_server::access::ServerAccess;
use patterm_server::config::ServerConfig;
use patterm_server::events::DataChanged;
use patterm_server::remote::{self, RouteAction, Tailscale};
use patterm_server::socket::{Access, Caller, Lane, Operations, Sockets};
use patterm_server::{App, AppOverrides, AppResult, AppState};
use serde_json::json;

const PORT: u16 = 48019;
const HOST: &str = "127.0.0.1:48019";
const ORIGIN: &str = "http://127.0.0.1:48019";

const NODE_HASH: &str =
    "scrypt$32768$8$1$LETN2E8Vi86CUPPfMmmTTg$Y1R0tqYtC22Rl2vgacKAt5bfhr4R-jkwXRJlXUYLN5c";
const NODE_SECRET: &str = "S3cr3t-golden-key_for-patterm-contract-tests-0123456789";
const NODE_TOKEN: &str = "1700000000000.v2_g6EgIkVTmaP_aojhpa9lxGAI-nlYoxNpjP4iYudI";

#[derive(Clone)]
struct TestApp(App);

impl std::ops::Deref for TestApp {
    type Target = App;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl TestApp {
    fn into_router(self) -> axum::Router {
        self.0.into_router()
    }

    fn request(&self, method: axum::http::Method, path: impl Into<String>) -> TestRequest {
        TestRequest {
            router: self.0.clone().into_router(),
            method,
            uri: path.into(),
            headers: axum::http::HeaderMap::new(),
            body: axum::body::Body::empty(),
        }
    }

    fn get(&self, path: impl Into<String>) -> TestRequest {
        self.request(axum::http::Method::GET, path)
    }

    fn post(&self, path: impl Into<String>) -> TestRequest {
        self.request(axum::http::Method::POST, path)
    }

    fn put(&self, path: impl Into<String>) -> TestRequest {
        self.request(axum::http::Method::PUT, path)
    }

    fn delete(&self, path: impl Into<String>) -> TestRequest {
        self.request(axum::http::Method::DELETE, path)
    }
}

struct TestRequest {
    router: axum::Router,
    method: axum::http::Method,
    uri: String,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
}

impl TestRequest {
    fn header(mut self, name: impl AsRef<str>, value: impl AsRef<str>) -> Self {
        let name = axum::http::header::HeaderName::from_bytes(name.as_ref().as_bytes())
            .expect("header name");
        let value =
            axum::http::header::HeaderValue::from_str(value.as_ref()).expect("header value");
        self.headers.insert(name, value);
        self
    }

    fn json<T: serde::Serialize>(mut self, value: T) -> Self {
        self.headers.insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::header::HeaderValue::from_static("application/json"),
        );
        self.body = axum::body::Body::from(serde_json::to_vec(&value).expect("json body"));
        self
    }

    fn body(mut self, body: impl Into<axum::body::Body>) -> Self {
        self.body = body.into();
        self
    }
}

impl IntoFuture for TestRequest {
    type Output = TestResponse;
    type IntoFuture = Pin<Box<dyn Future<Output = TestResponse> + Send + 'static>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            use tower::ServiceExt as _;
            let mut builder = axum::http::Request::builder()
                .method(self.method)
                .uri(&self.uri);
            *builder.headers_mut().expect("headers") = self.headers;
            let request = builder.body(self.body).expect("test request");
            let response = self.router.oneshot(request).await.expect("router oneshot");
            let status = response.status();
            let headers = response.headers().clone();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body")
                .to_vec();
            TestResponse {
                status,
                headers,
                body,
            }
        })
    }
}

struct TestResponse {
    status: axum::http::StatusCode,
    headers: axum::http::HeaderMap,
    body: Vec<u8>,
}

fn json_at<'a>(root: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    let mut current = root;
    for segment in path.split('.') {
        if let Some(object) = current.as_object() {
            current = object.get(segment)?;
        } else {
            let array = current.as_array()?;
            let index: usize = segment.parse().ok()?;
            current = array.get(index)?;
        }
    }
    Some(current)
}

impl TestResponse {
    fn assert_ok(&self) -> &Self {
        assert!(
            self.status.is_success(),
            "expected 2xx, got {}: {}",
            self.status,
            self.text()
        );
        self
    }

    fn assert_status(&self, expected: u16) -> &Self {
        assert_eq!(
            self.status.as_u16(),
            expected,
            "expected {expected}, got {}: {}",
            self.status,
            self.text()
        );
        self
    }

    fn assert_exact_json(&self, expected: impl std::borrow::Borrow<serde_json::Value>) -> &Self {
        assert_eq!(&self.json(), expected.borrow());
        self
    }

    fn assert_json_path(&self, path: &str, expected: impl Into<serde_json::Value>) -> &Self {
        let body = self.json();
        let actual =
            json_at(&body, path).unwrap_or_else(|| panic!("missing JSON path {path:?} in {body}"));
        assert_eq!(actual, &expected.into(), "JSON path {path:?} in {body}");
        self
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|error| panic!("invalid JSON ({error}): {}", self.text()))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn status(&self) -> u16 {
        self.status.as_u16()
    }
}

struct Server {
    app: TestApp,
    _data: tempfile::TempDir,
}

/// A booted, migrated server on its own data directory, optionally with a
/// `server-access.json` written by the TypeScript server.
async fn server(access: Option<serde_json::Value>) -> Server {
    server_with(PORT, access, None).await
}

/// As [`server`], on `port`, with `operations` on its socket.
async fn server_with(
    port: u16,
    access: Option<serde_json::Value>,
    operations: Option<Operations>,
) -> Server {
    let data = tempfile::tempdir().expect("data directory");
    if let Some(access) = access {
        std::fs::write(data.path().join("server-access.json"), access.to_string())
            .expect("server-access.json");
    }
    let config = ServerConfig {
        data_dir: data.path().to_path_buf(),
        port,
        public_origin: format!("http://127.0.0.1:{port}"),
        owner_login: None,
        renderer_dir: data.path().join("renderer"),
        app_root: data.path().join("app"),
        browser_idle_retire: None,
        service_data_dir: false,
        listen: vec![[127, 0, 0, 1].into()],
        host_binary: data.path().join("patterm-host"),
        mcp_binary: data.path().join("patterm-mcp"),
        history_home: patterm_server::history::HistoryHome::Isolated(data.path().join("home")),
        origin_from_env: false,
        supervised: false,
    };
    let access = ServerAccess::load(data.path()).expect("access");
    let overrides = AppOverrides {
        sockets: operations.map(Sockets::new),
        ..Default::default()
    };
    let app = AppState::build(config, access, overrides)
        .await
        .expect("build");
    app.db.migrate().await.expect("migrate");
    // As `serve` does after migrating.
    patterm_server::projects::ensure_personal_project(&app.db, data.path())
        .await
        .expect("Personal");
    Server {
        app: TestApp(app),
        _data: data,
    }
}

async fn call_conversation_output_result(
    server: &Server,
    tools: &patterm_server::mcp::Tools,
    caller: &Arc<patterm_server::mcp::Caller>,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let caller = caller.clone();
    let tool_tools = tools.clone();
    let raw = tool_tools
        .get("get_conversation_output")
        .expect("get_conversation_output")
        .run(
            patterm_server::mcp::Call {
                app: server.app.0.clone(),
                caller,
                tools: tool_tools.clone(),
            },
            args,
        )
        .await
        .map_err(|error| error.to_string())?;
    serde_json::from_str(raw.get()).map_err(|error| error.to_string())
}

async fn call_conversation_output(
    server: &Server,
    tools: &patterm_server::mcp::Tools,
    caller: &Arc<patterm_server::mcp::Caller>,
    args: serde_json::Value,
) -> serde_json::Value {
    call_conversation_output_result(server, tools, caller, args)
        .await
        .expect("conversation output")
}

fn node_access() -> serde_json::Value {
    json!({ "version": 1, "password": NODE_HASH, "secret": NODE_SECRET })
}

/// Node's `createHmac('sha256', secret).update('session.' + issued).digest('base64url')`.
fn node_signature(secret: &str, issued: &str) -> String {
    use hmac::{Hmac, Mac as _};
    let mut mac = <Hmac<sha2::Sha256>>::new_from_slice(secret.as_bytes()).expect("key");
    mac.update(format!("session.{issued}").as_bytes());
    BASE64URL.encode(mac.finalize().into_bytes())
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis()
}

/// The session cookie's value from a `Set-Cookie` header.
fn session_cookie(response: &TestResponse) -> String {
    let set_cookie = response
        .header("set-cookie")
        .unwrap_or_else(|| panic!("set-cookie"));
    let value = set_cookie
        .strip_prefix("patterm_session=")
        .and_then(|rest| rest.split_once(';'))
        .map(|(value, _)| value)
        .expect("cookie value")
        .to_owned();
    let (issued, signature) = value.split_once('.').expect("issued.signature");
    assert!(
        !issued.is_empty() && issued.bytes().all(|byte| byte.is_ascii_digit()),
        "issued-at timestamp in {value}"
    );
    assert!(
        !signature.is_empty() && !signature.contains('.'),
        "HMAC signature in {value}"
    );
    for attribute in ["Path=/", "Max-Age=31536000", "HttpOnly", "SameSite=Strict"] {
        assert!(
            set_cookie.split(';').any(|part| part.trim() == attribute),
            "{attribute} in {set_cookie}"
        );
    }
    value
}

#[tokio::test]
async fn the_web_client_revalidates_assets_and_keeps_session_html_private() {
    let server = server(Some(node_access())).await;
    let app = &server.app;
    let dir = server._data.path().join("renderer");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("index.html"),
        r#"<head></head><script src="/boot.js"></script>Rune"#,
    )
    .unwrap();
    std::fs::write(dir.join("sw.js"), "worker").unwrap();
    let wasm = dir.join("app_bg.wasm");
    std::fs::write(&wasm, "first").unwrap();

    // Links and tabs from when Rune was at /experimental/.
    for (former, now) in [
        ("/experimental", "/"),
        ("/experimental/", "/"),
        ("/experimental/usage", "/usage"),
        (
            "/experimental/projects/p/history?conversation=c&message=m",
            "/projects/p/history?conversation=c&message=m",
        ),
        ("/experimental//evil.example", "/evil.example"),
    ] {
        let redirect = app.get(former).header("host", HOST).await;
        redirect.assert_status(307);
        assert_eq!(redirect.header("location"), Some(now), "{former}");
    }

    // Every page, old Vue ones included, is Rune with this browser's session.
    for path in [
        "/",
        "/feed",
        "/projects/p/agents/a",
        "/projects/p/launches/l",
    ] {
        let page = app
            .get(path)
            .header("host", HOST)
            .header("if-none-match", "*")
            .await;
        page.assert_ok();
        assert!(page.text().contains("Rune"), "{path}");
        assert!(page.text().contains("&quot;signed_in&quot;:false"));
        assert_eq!(page.header("cache-control"), Some("no-store"));
    }
    app.get("/missing.js")
        .header("host", HOST)
        .await
        .assert_status(404);
    let worker = app.get("/sw.js").header("host", HOST).await;
    worker.assert_ok();
    assert_eq!(
        worker.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(worker.header("cache-control"), Some("no-cache"));

    // A Vue page left open reloads into Rune when it loads its next script.
    let chunk = app
        .get("/assets/SettingsPage-1a2b3c.js")
        .header("host", HOST)
        .await;
    chunk.assert_ok();
    assert_eq!(chunk.text(), "location.reload();");
    assert_eq!(chunk.header("cache-control"), Some("no-store"));

    let url = "/app_bg.wasm";
    let asset = app.get(url).header("host", HOST).await;
    asset.assert_ok();
    assert_eq!(asset.header("content-type"), Some("application/wasm"));
    assert_eq!(asset.text(), "first");
    let tag = asset.header("etag").unwrap();
    let cached = app
        .get(url)
        .header("host", HOST)
        .header("if-none-match", tag)
        .await;
    cached.assert_status(304);
    assert_eq!(cached.header("etag"), Some(tag));
    assert!(cached.text().is_empty());
    std::fs::write(&wasm, "other").unwrap();
    let updated = app
        .get(url)
        .header("host", HOST)
        .header("if-none-match", tag)
        .await;
    updated.assert_ok();
    assert_eq!(updated.text(), "other");
    assert_ne!(updated.header("etag"), Some(tag));

    // A configured directory that holds a Vue build gives way to the install's.
    std::fs::remove_file(wasm).unwrap();
    let installed = server._data.path().join("app/dist/renderer");
    std::fs::create_dir_all(&installed).unwrap();
    std::fs::write(installed.join("index.html"), "<head></head>Installed").unwrap();
    std::fs::write(installed.join("app_bg.wasm"), "").unwrap();
    let page = app.get("/").header("host", HOST).await;
    page.assert_ok();
    assert!(page.text().contains("Installed"), "{}", page.text());
}

#[tokio::test]
async fn a_signed_in_cookie_matches_node() {
    let server = server(Some(node_access())).await;
    let app = &server.app;

    // The test's signer reproduces Node's cookie, so it stands in for Node below.
    let (issued, signature) = NODE_TOKEN.split_once('.').expect("token");
    assert_eq!(node_signature(NODE_SECRET, issued), signature);

    // A refused login must not set a cookie.
    let refused = app
        .post("/api/login")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "password": "correct horse" }))
        .await;
    refused
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Wrong password" }));
    assert!(
        refused.header("set-cookie").is_none(),
        "a refused login must not set a cookie"
    );

    // Node's 2023 cookie is expired, so a browser with it is refused and
    // reads as signed out.
    app.get("/api/settings/appearance")
        .header("host", HOST)
        .header("cookie", format!("other=1; patterm_session={NODE_TOKEN}"))
        .await
        .assert_status(401);
    app.get("/api/session")
        .header("host", HOST)
        .header("cookie", format!("patterm_session={NODE_TOKEN}"))
        .await
        .assert_exact_json(json!({ "password_set": true, "signed_in": false, "tailnet": false }));

    // NFKC: the hash was made from "ﬁ", the sign-in sends "fi".
    let response = app
        .post("/api/login")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "password": "correct horse fi" }))
        .await;
    response
        .assert_ok()
        .assert_exact_json(json!({ "signed_in": true }));
    let cookie = session_cookie(&response);
    let (issued, signature) = cookie.split_once('.').expect("issued.signature");
    assert_eq!(
        node_signature(NODE_SECRET, issued),
        signature,
        "the server signs as Node does"
    );
    let header = format!("other=1; patterm_session={cookie}");

    // The real protected route now answers, and the page carries the state.
    // An ordinary request validates the cookie but never reissues it.
    let protected = app
        .get("/api/settings/appearance")
        .header("host", HOST)
        .header("cookie", &header)
        .await;
    protected.assert_ok();
    assert!(
        protected.header("set-cookie").is_none(),
        "an ordinary request must not reissue the session cookie"
    );
    let session = app
        .get("/api/session")
        .header("host", HOST)
        .header("cookie", &header)
        .await;
    session.assert_exact_json(json!({ "password_set": true, "signed_in": true, "tailnet": false }));
    assert!(
        session.header("set-cookie").is_none(),
        "a session read must not reissue the session cookie"
    );

    // The page carries the same state, so it starts signed in without asking.
    let renderer = server._data.path().join("renderer");
    std::fs::create_dir_all(&renderer).expect("renderer");
    std::fs::write(
        renderer.join("index.html"),
        "<html><head></head><body></body></html>",
    )
    .expect("index");
    std::fs::write(renderer.join("app_bg.wasm"), "").expect("client");
    let page = app
        .get("/")
        .header("host", HOST)
        .header("cookie", &header)
        .await;
    page.assert_ok();
    assert!(
        page.text().contains(r#"&quot;signed_in&quot;:true"#),
        "{}",
        page.text()
    );
    assert!(
        page.header("set-cookie").is_none(),
        "a page load must not reissue the session cookie"
    );
    let page = app.get("/").header("host", HOST).await;
    page.assert_ok();
    assert!(
        page.text().contains(r#"&quot;signed_in&quot;:false"#),
        "{}",
        page.text()
    );

    let health = app
        .get("/health")
        .header("host", HOST)
        .header("cookie", &header)
        .await;
    health.assert_ok();
    assert!(
        health.header("set-cookie").is_none(),
        "health must not reissue the session cookie"
    );

    // A fresh Node-minted cookie is accepted; expired NODE_TOKEN and tampered
    // cookies are refused.
    let issued = now_ms().to_string();
    let fresh = format!("{issued}.{}", node_signature(NODE_SECRET, &issued));
    for (token, status) in [(fresh.as_str(), 200), (NODE_TOKEN, 401), ("1.x", 401)] {
        app.get("/api/settings/appearance")
            .header("host", HOST)
            .header("cookie", format!("other=1; patterm_session={token}"))
            .await
            .assert_status(status);
    }

    // Logging out clears the cookie with Max-Age=0.
    let logged_out = app
        .post("/api/logout")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &header)
        .await;
    logged_out
        .assert_ok()
        .assert_exact_json(json!({ "signed_in": false }));
    let cleared = logged_out
        .header("set-cookie")
        .expect("logout must send the cleared session cookie");
    assert!(cleared.starts_with("patterm_session=;"), "{cleared}");
    for attribute in ["Path=/", "Max-Age=0", "HttpOnly", "SameSite=Strict"] {
        assert!(
            cleared.split(';').any(|part| part.trim() == attribute),
            "{attribute} in {cleared}"
        );
    }
}

#[tokio::test]
async fn rotating_the_password_closes_sockets_and_revokes_other_sessions() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let origin = format!("http://127.0.0.1:{port}");
    let host = format!("127.0.0.1:{port}");
    let server = server_with(port, Some(node_access()), Some(lane_operations())).await;
    let app = &server.app;
    let router = app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });

    let first = app
        .post("/api/login")
        .header("host", &host)
        .header("origin", &origin)
        .json(json!({ "password": "correct horse fi" }))
        .await;
    first.assert_ok();
    let first_cookie = session_cookie(&first);
    let second = app
        .post("/api/login")
        .header("host", &host)
        .header("origin", &origin)
        .json(json!({ "password": "correct horse fi" }))
        .await;
    second.assert_ok();
    let second_cookie = session_cookie(&second);

    // Both browsers hold authenticated sockets.
    let first_header = format!("patterm_session={first_cookie}");
    let second_header = format!("patterm_session={second_cookie}");
    let mut first_socket = Client::connect_with_cookie(port, Some(&origin), Some(&first_header))
        .await
        .expect("first socket");
    let mut second_socket = Client::connect_with_cookie(port, Some(&origin), Some(&second_header))
        .await
        .expect("second socket");
    assert_eq!(
        first_socket.call("nope", json!({})).await["error"],
        "Unknown operation"
    );
    assert_eq!(
        second_socket.call("nope", json!({})).await["error"],
        "Unknown operation"
    );

    // Changing the password as the first browser closes every live socket,
    // gives that browser a fresh session, and revokes the second's session.
    let rotated = app
        .post("/api/access/password")
        .header("host", &host)
        .header("origin", &origin)
        .header("cookie", &first_header)
        .json(json!({
            "current": "correct horse fi",
            "password": "correct horse battery"
        }))
        .await;
    rotated
        .assert_ok()
        .assert_exact_json(json!({ "password_set": true }));
    let rotated_cookie = session_cookie(&rotated);
    assert_ne!(rotated_cookie, first_cookie);
    assert_eq!(first_socket.close_code().await, Some(4001));
    assert_eq!(second_socket.close_code().await, Some(4001));

    for cookie in [&first_cookie, &second_cookie] {
        app.get("/api/settings/appearance")
            .header("host", &host)
            .header("cookie", format!("patterm_session={cookie}"))
            .await
            .assert_status(401);
    }
    app.get("/api/settings/appearance")
        .header("host", &host)
        .header("cookie", format!("patterm_session={rotated_cookie}"))
        .await
        .assert_ok();

    // A reconnect with the revoked cookie is refused; the changing browser's
    // new one is accepted.
    assert!(
        Client::connect_with_cookie(port, Some(&origin), Some(&second_header))
            .await
            .is_err()
    );
    let mut reconnected = Client::connect_with_cookie(
        port,
        Some(&origin),
        Some(&format!("patterm_session={rotated_cookie}")),
    )
    .await
    .expect("reconnect");
    assert_eq!(
        reconnected.call("nope", json!({})).await["error"],
        "Unknown operation"
    );

    // A refused password change leaves the browser's cookie alone: only a
    // successful lifecycle change may reissue it.
    let refused = app
        .post("/api/access/password")
        .header("host", &host)
        .header("origin", &origin)
        .header("cookie", format!("patterm_session={rotated_cookie}"))
        .json(json!({
            "current": "not the password",
            "password": "another password"
        }))
        .await;
    refused
        .assert_status(422)
        .assert_exact_json(json!({ "message": "The current password is wrong" }));
    assert!(
        refused.header("set-cookie").is_none(),
        "a refused password change must not reissue the cookie"
    );

    // The new password signs in a fresh browser.
    app.post("/api/login")
        .header("host", &host)
        .header("origin", &origin)
        .json(json!({ "password": "correct horse battery" }))
        .await
        .assert_ok();
}

/// The owner UI's peer link authenticates as a host; it is not a browser
/// session. A browser with no session is refused, while a `client.api`
/// request carrying the link's marker reaches the same owner route.
#[tokio::test]
async fn an_authenticated_peer_reaches_owner_routes_without_a_browser_session() {
    let server = server(Some(node_access())).await;
    server
        .app
        .get("/api/projects")
        .header("host", HOST)
        .await
        .assert_status(401);

    let routes = server.app.clone().into_router();
    patterm_server::relay::start(&server.app.peers, server.app.sockets.clone(), routes);
    let caller = patterm_server::pairing::PeerCaller {
        host_id: "host_a".to_owned(),
        name: "workstation".to_owned(),
        generation: 1,
    };
    let listed = patterm_server::relay::serve::api(
        &server.app,
        &caller,
        json!({ "method": "GET", "path": "/api/projects" }),
    )
    .await
    .expect("the relayed owner read runs");
    assert!(
        listed
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"] == "project_personal")),
        "{listed}"
    );
}

#[test]
fn an_access_file_without_a_password_field_is_refused() {
    let data = tempfile::tempdir().expect("data directory");
    let file = data.path().join("server-access.json");
    let write = |access: serde_json::Value| {
        std::fs::write(&file, access.to_string()).expect("server-access.json");
    };

    write(json!({ "version": 1, "secret": NODE_SECRET }));
    assert!(ServerAccess::load(data.path()).is_err());

    // An explicit null is deliberate passwordless mode, as in TypeScript.
    write(json!({ "version": 1, "password": null, "secret": NODE_SECRET }));
    let access = ServerAccess::load(data.path()).expect("passwordless");
    assert!(!access.password_set());
    assert!(access.allows(None));

    write(node_access());
    let access = ServerAccess::load(data.path()).expect("with a password");
    assert!(!access.allows(None));
    let issued = now_ms().to_string();
    let cookie = format!(
        "patterm_session={issued}.{}",
        node_signature(NODE_SECRET, &issued)
    );
    assert!(access.allows(Some(&cookie)));
}

/// Presets, models and transcript images as the client reads them. The
/// shapes are the TypeScript server's (`HarnessPresets`, `ModelCatalog`,
/// `integrated_image`), written from its schemas; the agent-facing replies
/// are goldened in `goldens/mcp`.
#[tokio::test]
async fn harness_settings_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let images = server._data.path().join("transcript-images");
    let events = app.events.fake();
    let get = |path: String| app.get(&path).header("host", HOST);
    let put = |body: serde_json::Value| {
        app.put("/api/settings/harness-presets")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };
    let seeded: Vec<_> = ["claude", "codex", "opencode", "agy"]
            .iter()
            .map(|harness| json!({ "id": format!("preset_default_{harness}"), "harness": harness, "name": "Default", "model": null, "reasoning": null, "serviceTier": null, "look": null }))
            .collect();
    get("/api/settings/harness-presets".into())
            .await
            .assert_ok()
            .assert_exact_json(json!({
                "presets": seeded,
                "defaultPresetIdByHarness": { "claude": "preset_default_claude", "codex": "preset_default_codex", "opencode": "preset_default_opencode", "agy": "preset_default_agy" }
            }));

    for refused in [
        json!({ "presets": [{ "id": "a", "harness": "claude", "name": "x", "reasoning": "high" }] }),
        json!({ "presets": [{ "id": "a", "harness": "claude", "name": "x", "model": "m", "serviceTier": "priority" }] }),
        json!({ "presets": [{ "id": "a", "harness": "codex", "name": "x" }, { "id": "b", "harness": "codex", "name": "X" }] }),
        json!({ "presets": [{ "id": "a", "harness": "codex", "name": "   " }] }),
        json!({ "presets": [], "defaultPresetIdByHarness": { "codex": "missing" } }),
        json!({ "presets": [{ "id": "a", "harness": "rawpty", "name": "x" }] }),
    ] {
        put(refused).await.assert_status(422);
    }

    // Strings are trimmed, a look this version can't draw reads as none,
    // and unknown fields are dropped.
    let look = json!({ "color": "teal", "shape": "egg", "finish": "soft", "marking": "none", "eyes": "dots", "mouth": "smile", "cheeks": true, "hat": "none", "accent": "pink", "idle": "blink" });
    let saved = json!({
        "presets": [
            { "id": "preset_fast", "harness": "codex", "name": "Fast", "model": "gpt-5.5", "reasoning": "high", "serviceTier": "priority", "look": look },
            { "id": "preset_deep", "harness": "claude", "name": "Deep", "model": null, "reasoning": null, "serviceTier": null, "look": null }
        ],
        "defaultPresetIdByHarness": { "claude": null, "codex": "preset_fast", "opencode": null, "agy": null }
    });
    put(json!({
            "presets": [
                { "id": "preset_fast", "harness": "codex", "name": " Fast ", "model": "gpt-5.5", "reasoning": "high", "serviceTier": "priority", "look": look, "retired": 1 },
                { "id": "preset_deep", "harness": "claude", "name": "Deep", "look": { "color": "chartreuse" } }
            ],
            "defaultPresetIdByHarness": { "codex": "preset_fast" }
        }))
        .await
        .assert_ok()
        .assert_exact_json(&saved);
    get("/api/settings/harness-presets".into())
        .await
        .assert_exact_json(&saved);
    events.assert_dispatched_times::<DataChanged>(1);

    get("/api/harnesses/models".into())
            .await
            .assert_ok()
            .assert_exact_json(json!({ "providers": { "claude": null, "codex": null, "opencode": null, "agy": null } }));
    get("/api/harnesses".into())
        .await
        .assert_ok()
        .assert_exact_json(json!({ "harnesses": [] }));

    let png = PNG.split_once(',').expect("data URL").1;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(png)
        .expect("PNG");
    let hash = hex::encode(sha2::Digest::finalize(sha2::Digest::chain_update(
        <sha2::Sha256 as sha2::Digest>::new(),
        &bytes,
    )));
    get(format!("/api/transcript-images/{hash}"))
        .await
        .assert_status(404);
    std::fs::create_dir_all(&images).expect("image directory");
    std::fs::write(
        images.join(format!("{hash}.png")),
        base64::engine::general_purpose::STANDARD
            .decode(png)
            .expect("PNG"),
    )
    .expect("stored image");
    get(format!("/api/transcript-images/{hash}"))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "mime": "image/png", "data": png }));
    // A file that isn't what its name says is never served.
    let other = "cd".repeat(32);
    std::fs::write(images.join(format!("{other}.png")), b"GIF89a....").expect("wrong type");
    get(format!("/api/transcript-images/{other}"))
        .await
        .assert_status(404);
    // Nor one whose bytes don't hash to its name.
    let renamed = "ef".repeat(32);
    std::fs::write(images.join(format!("{renamed}.png")), &bytes).expect("renamed");
    get(format!("/api/transcript-images/{renamed}"))
        .await
        .assert_status(404);
    get("/api/transcript-images/..%2Fapp.db".into())
        .await
        .assert_status(404);
}

#[tokio::test]
async fn appearance_survives_reopening_the_server() {
    let Server { app, _data: data } = server(None).await;
    let config = app.config.clone();
    let mut appearance = app
        .get("/api/settings/appearance")
        .header("host", HOST)
        .await
        .json();
    appearance["conversationWidth"] = json!("wide");
    appearance["diffViewer"] = json!("deck");
    appearance["terminalFontSizePx"] = json!(19);
    appearance["mobileConversationFontSizePx"] = json!(16);
    app.put("/api/settings/appearance")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(appearance.clone())
        .await
        .assert_exact_json(&appearance);
    app.db.close().await;
    drop(app);

    let access = ServerAccess::load(data.path()).expect("reload access");
    let reopened = TestApp(
        AppState::build(config, access, AppOverrides::default())
            .await
            .expect("rebuild server"),
    );
    reopened.db.migrate().await.expect("migrate");
    reopened
        .get("/api/settings/appearance")
        .header("host", HOST)
        .await
        .assert_exact_json(&appearance);
}

#[tokio::test]
async fn settings_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let events = app.events.fake();
    let defaults = json!({
        "uiFont": { "preset": "inter", "customFamily": "" },
        "terminalFont": { "preset": "jetbrains-nerd", "customFamily": "" },
        "terminalFontSizePx": 14,
        "mobileTerminalFontSizePx": 12,
        "terminalContainer": true,
        "conversationFontSizePx": 14,
        "mobileConversationFontSizePx": 14,
        "conversationWidth": "default",
        "conversationBreakout": "off",
        "conversationToolNames": false,
        "conversationAgentMessages": false,
        "historyImportToasts": true,
        "diffViewer": "drawer",
        "personalProject": false
    });
    let get = |path: &'static str| app.get(path).header("host", HOST);
    let put = |path: &'static str, body: serde_json::Value| {
        app.put(path)
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };
    get("/api/settings/appearance")
        .await
        .assert_ok()
        .assert_exact_json(&defaults);
    get("/api/settings/sidebar").await.assert_exact_json(
        json!({ "projects": [], "sections": [], "knownProjects": [], "knownSections": [] }),
    );

    // Missing fields take defaults, unknown ones are dropped, sizes round
    // after the range check, and a custom family is trimmed.
    let mut saved = defaults.clone();
    saved["terminalFont"] = json!({ "preset": "comic-mono", "customFamily": "Iosevka Term" });
    saved["terminalFontSizePx"] = json!(24);
    saved["conversationFontSizePx"] = json!(14);
    saved["personalProject"] = json!(true);
    put(
        "/api/settings/appearance",
        json!({
            "terminalFont": { "preset": "comic-mono", "customFamily": "  Iosevka Term " },
            "terminalFontSizePx": 23.6,
            "conversationFontSizePx": 13.5,
            "personalProject": true,
            "retired": "ignored"
        }),
    )
    .await
    .assert_ok()
    .assert_exact_json(&saved);
    get("/api/settings/appearance")
        .await
        .assert_exact_json(&saved);

    for refused in [
        json!({ "terminalFontSizePx": 24.4 }),
        json!({ "terminalFontSizePx": "14" }),
        json!({ "diffViewer": "tree" }),
        json!({ "uiFont": { "customFamily": "x".repeat(241) } }),
    ] {
        put("/api/settings/appearance", refused)
            .await
            .assert_status(422);
    }
    get("/api/settings/appearance")
        .await
        .assert_exact_json(&saved);

    let sidebar = json!({ "projects": ["project_1"], "sections": ["todos"], "knownProjects": ["project_1"], "knownSections": [] });
    put("/api/settings/sidebar", sidebar.clone())
        .await
        .assert_exact_json(&sidebar);
    get("/api/settings/sidebar")
        .await
        .assert_exact_json(&sidebar);

    // Appearance and sidebar changes refresh the workbench.
    events.assert_dispatched_times::<DataChanged>(2);

    // A stored value that no longer reads gives the defaults.
    sqlx::query("update settings set value = ? where key = 'ui.appearance.v1'")
        .bind(r#"{"terminalFontSizePx": 99}"#)
        .execute(app.db.write())
        .await
        .expect("overwrite");
    get("/api/settings/appearance")
        .await
        .assert_exact_json(&defaults);

    // Usage: the plans, and the summary for each range the page offers.
    let plans = json!({
        "currency": "GBP",
        "usdRate": 0.764,
        "plans": { "claude": null, "codex": null, "agy": null },
        "runawayAlerts": true
    });
    get("/api/settings/usage-plans")
        .await
        .assert_ok()
        .assert_exact_json(&plans);
    let mut chosen = plans.clone();
    chosen["currency"] = json!("EUR");
    chosen["usdRate"] = json!(1.25);
    chosen["plans"]["claude"] = json!(90.0);
    chosen["plans"]["codex"] = json!(42.5);
    chosen["runawayAlerts"] = json!(false);
    put(
        "/api/settings/usage-plans",
        json!({
            "currency": " eur ",
            "usdRate": 1.25,
            "plans": { "claude": 90, "codex": 42.5 },
            "runawayAlerts": false
        }),
    )
    .await
    .assert_ok()
    .assert_exact_json(&chosen);
    for refused in [
        json!({ "usdRate": 0 }),
        json!({ "usdRate": 100001 }),
        json!({ "currency": "EURO" }),
        json!({ "plans": { "claude": -1 } }),
        json!({ "plans": { "agy": 100001 } }),
        json!({ "runawayAlerts": "yes" }),
        json!({ "unknown": true }),
    ] {
        put("/api/settings/usage-plans", refused)
            .await
            .assert_status(422);
    }
    get("/api/settings/usage-plans")
        .await
        .assert_exact_json(&chosen);
    let summary = get("/api/usage?days=7").await.assert_ok().json();
    assert_eq!(summary["days"], json!(7));
    assert_eq!(summary["dayKeys"].as_array().map(Vec::len), Some(7));
    // The Usage page's plan values are the settings just saved, in that currency.
    let summary_plans = summary["plans"].as_array().expect("plans array");
    assert_eq!(summary_plans.len(), 2, "{summary_plans:?}");
    assert_eq!(summary_plans[0]["harness"], json!("claude"));
    assert_eq!(summary_plans[0]["currency"], json!("EUR"));
    assert_eq!(summary_plans[0]["monthlyPrice"], json!(90.0));
    assert_eq!(summary_plans[0]["valuePerPointUsd"], json!(null));
    assert_eq!(summary_plans[1]["harness"], json!("codex"));
    assert_eq!(summary_plans[1]["monthlyPrice"], json!(42.5));
    get("/api/usage?days=5").await.assert_status(422);

    // Telemetry is off until turned on with a project key; each opt-in
    // gets a new epoch, and reports under any other are refused.
    let off = json!({ "enabled": false, "apiKey": "", "host": "us", "epoch": null });
    get("/api/settings/telemetry")
        .await
        .assert_ok()
        .assert_exact_json(&off);
    let report = |epoch: &str| json!({ "epoch": epoch, "clicks": { "Usage:button": 2 }, "views": { "usage": 1 } });
    let post = |path: &'static str, body: serde_json::Value| {
        app.post(path)
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };
    let stray = "00000000-0000-4000-8000-000000000000";
    post("/api/telemetry/record", report(stray))
        .await
        .assert_exact_json(json!({ "accepted": false }));
    let refused = put(
        "/api/settings/telemetry",
        json!({ "enabled": true, "apiKey": "not-a-key", "host": "eu" }),
    )
    .await;
    refused.assert_status(422);
    assert!(
        refused.json()["errors"]["apiKey"]
            .as_array()
            .is_some_and(|messages| !messages.is_empty()),
        "the validation error names apiKey: {}",
        refused.json()
    );
    // Without a key, turning it on leaves it off.
    put(
        "/api/settings/telemetry",
        json!({ "enabled": true, "apiKey": "", "host": "eu" }),
    )
    .await
    .assert_exact_json(json!({ "enabled": false, "apiKey": "", "host": "eu", "epoch": null }));
    let on = put(
        "/api/settings/telemetry",
        json!({ "enabled": true, "apiKey": " phc_test-key ", "host": "eu" }),
    )
    .await
    .assert_ok()
    .json();
    let epoch = on["epoch"].as_str().expect("an epoch").to_owned();
    assert_eq!(on["apiKey"], json!("phc_test-key"));
    let again = put(
        "/api/settings/telemetry",
        json!({ "enabled": true, "apiKey": "phc_test-key", "host": "us" }),
    )
    .await
    .json();
    assert_eq!(
        again["epoch"],
        json!(epoch),
        "a saved change keeps the opt-in"
    );
    post("/api/telemetry/record", report(stray))
        .await
        .assert_exact_json(json!({ "accepted": false }));
    post("/api/telemetry/record", report(&epoch))
        .await
        .assert_exact_json(json!({ "accepted": true }));
    post(
        "/api/telemetry/record",
        json!({ "epoch": epoch, "clicks": { "has spaces": 1 } }),
    )
    .await
    .assert_status(422);
    // As Zod read them: optional fields may be left out but not null, and
    // the note's limit is in UTF-16 units.
    for refused in [
        (
            "/api/telemetry/record",
            json!({ "epoch": epoch, "app_version": null }),
        ),
        (
            "/api/telemetry/record",
            json!({ "epoch": epoch, "components": null }),
        ),
        (
            "/api/telemetry/feedback",
            json!({ "sentiment": "like", "feature": null }),
        ),
        (
            "/api/telemetry/feedback",
            json!({ "sentiment": "like", "note": "😀".repeat(1001) }),
        ),
    ] {
        post(refused.0, refused.1).await.assert_status(422);
    }
    post(
        "/api/telemetry/feedback",
        json!({ "sentiment": "like", "note": " handy " }),
    )
    .await
    .assert_exact_json(json!({ "accepted": true }));
    // A send holds the opt-in's ID and identifiers, and turned off,
    // nothing is sent.
    let telemetry = &app.telemetry;
    // Whether consent was still in force, and no opt-out acknowledged,
    // as each request reached the transport.
    let opted_out = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let submitted = Arc::new(Mutex::new(Vec::<bool>::new()));
    let http = {
        let (fake_app, opted_out, submitted) = (
            app.0.clone(),
            Arc::clone(&opted_out),
            Arc::clone(&submitted),
        );
        app.http.fake(move |_| {
            let consented = fake_app.telemetry.enabled()
                && !opted_out.load(std::sync::atomic::Ordering::SeqCst);
            submitted.lock().expect("submissions").push(consented);
            patterm_server::outbound_http::OutboundHttp::response()
        })
    };
    telemetry.flush(app).await;
    let sent = http.sent();
    assert_eq!(sent.len(), 1, "one batch");
    assert_eq!(sent[0].url(), "https://us.i.posthog.com/batch/");
    let body: serde_json::Value = sent[0].json().expect("a JSON batch");
    assert_eq!(body["api_key"], json!("phc_test-key"));
    let batch = body["batch"].as_array().expect("events").clone();
    assert!(
        batch
            .iter()
            .all(|event| event["distinct_id"] == json!(epoch)
                && event["properties"]["$process_person_profile"] == json!(false)
                && event["properties"]["$geoip_disable"] == json!(true))
    );
    let named = |name: &str| {
        batch
            .iter()
            .filter(|event| event["event"] == json!(name))
            .map(|event| event["properties"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(named("ui_clicked")[0]["feature"], json!("Usage:button"));
    assert_eq!(named("ui_clicked")[0]["count"], json!(2));
    assert_eq!(named("feedback")[0]["note"], json!("handy"));
    assert_eq!(named("telemetry_enabled").len(), 1);
    let channels = named("channel_called");
    assert!(
        channels
            .iter()
            .any(|properties| properties["channel"] == json!("PUT /api/settings/telemetry"))
    );
    assert!(channels.iter().all(|properties| {
        !properties["channel"]
            .as_str()
            .unwrap_or("")
            .contains("/telemetry/")
    }));
    assert!(
        named("feature_inventory")[0]["tools"]
            .as_array()
            .is_some_and(|tools| tools.contains(&json!("usage_summary")))
    );
    telemetry.flush(app).await;
    assert_eq!(http.sent().len(), 1, "nothing new, nothing sent");
    put(
        "/api/settings/telemetry",
        json!({ "enabled": false, "apiKey": "phc_test-key", "host": "us" }),
    )
    .await
    .assert_exact_json(
        json!({ "enabled": false, "apiKey": "phc_test-key", "host": "us", "epoch": null }),
    );
    post("/api/telemetry/feedback", json!({ "sentiment": "dislike" }))
        .await
        .assert_exact_json(json!({ "accepted": false }));
    telemetry.flush(app).await;
    assert_eq!(http.sent().len(), 1, "off sends nothing");
    let reopened = put(
        "/api/settings/telemetry",
        json!({ "enabled": true, "apiKey": "phc_test-key", "host": "us" }),
    )
    .await
    .json();
    assert_ne!(
        reopened["epoch"],
        json!(epoch),
        "turning it on again starts a new opt-in"
    );
    // Opting out while a send gathers and submits: the opt-out waits for
    // the send, so nothing reaches the transport after it is acknowledged,
    // and what goes out carries the opt-in it was gathered under.
    let reopened = reopened["epoch"].as_str().expect("a new epoch").to_owned();
    let before = http.sent().len();
    let opt_out = patterm_protocol::telemetry::TelemetrySettingsUpdate {
        enabled: false,
        api_key: "phc_test-key".into(),
        host: patterm_protocol::telemetry::TelemetryHost::Us,
    };
    let ((), off) = tokio::join!(telemetry.flush(app), async {
        let off = telemetry.update(app, opt_out).await;
        opted_out.store(true, std::sync::atomic::Ordering::SeqCst);
        off
    });
    assert_eq!(off.expect("opted out").epoch, None);
    assert!(
        submitted
            .lock()
            .expect("submissions")
            .iter()
            .all(|consented| *consented),
        "a request reached the transport after opting out"
    );
    let sent = http.sent();
    for request in &sent[before..] {
        let body: serde_json::Value = request.json().expect("a JSON batch");
        assert!(
            body["batch"]
                .as_array()
                .expect("events")
                .iter()
                .all(|event| event["distinct_id"] == json!(reopened)),
            "each event carries the opt-in it was gathered under"
        );
    }
    let after = sent.len();
    telemetry.flush(app).await;
    assert_eq!(http.sent().len(), after, "nothing is sent after opting out");

    // Writes need this server's origin.
    app.put("/api/settings/appearance")
        .header("host", HOST)
        .json(json!({}))
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "message": "Request origin is not allowed" }));
}

#[tokio::test]
async fn auto_summary_settings_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let get = |path: &'static str| app.get(path).header("host", HOST);
    let put = |body: serde_json::Value| {
        app.put("/api/settings/auto-summaries")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };
    run_sql(
        &app.db,
        "insert into harness_installations (id, harness, executable_path, version, status, discovered_at, last_checked_at) values
           ('harness_codex', 'codex', '/usr/bin/codex', '1', 'available', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_alpha', 'Alpha', '/tmp/alpha', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
         insert into processes (id, project_id, kind, name, status, created_at, updated_at,
             auto_summary, auto_summary_at, auto_summary_provider, auto_summary_model, auto_summary_coverage, auto_status) values
           ('process_1', 'project_alpha', 'agent', 'Agent', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z',
             'Split the parser.', '2026-12-01T00:01:00.000Z', 'codex', 'gpt-5.6-luna', 'complete', 'Writing tests');
         insert into sessions (id, project_id, process_id, harness, session_role, started_at, auto_title) values
           ('session_1', 'project_alpha', 'process_1', 'codex', 'orchestrator', '2026-12-01T00:00:00.000Z', 'Parser split')",
    )
    .await
    .expect("fixture");

    let defaults = json!({
        "enabled": false,
        "provider": "claude",
        "models": { "claude": "haiku", "codex": "gpt-5.6-luna", "opencode": "gpt-5.6-luna" },
        "reasoning": { "claude": null, "codex": "low" },
        "intervalSeconds": 30,
        "titles": true
    });
    let status: serde_json::Value = get("/api/settings/auto-summaries").await.assert_ok().json();
    assert_eq!(status["settings"], defaults);
    assert_eq!(status["inFlight"], json!(0));
    assert_eq!(
        status["providers"],
        json!([
            { "provider": "claude", "available": false, "reason": "Claude Code was not discovered. Install it and sign in with its native CLI." },
            { "provider": "codex", "available": true, "reason": null },
            { "provider": "opencode", "available": false, "reason": "OpenCode was not discovered. Install it and sign in with its native CLI." }
        ])
    );

    // Turning summaries on needs the provider's CLI.
    put(json!({ "enabled": true }))
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "Claude Code was not discovered. Install it and sign in with its native CLI." }));

    // A save changes only the fields it names, trimming model IDs.
    let mut saved = defaults.clone();
    saved["enabled"] = json!(true);
    saved["provider"] = json!("codex");
    saved["models"]["codex"] = json!("gpt-5.6-mini");
    put(json!({ "enabled": true, "provider": "codex", "models": { "codex": " gpt-5.6-mini " } }))
        .await
        .assert_ok()
        .assert_exact_json(&saved);
    // Null puts a level back to the model's own; one left out stays.
    saved["reasoning"]["codex"] = json!(null);
    put(json!({ "reasoning": { "codex": null } }))
        .await
        .assert_exact_json(&saved);
    // The whole setting, as the client sends it, reads as a patch too.
    saved["intervalSeconds"] = json!(60);
    put(saved.clone()).await.assert_exact_json(&saved);

    for refused in [
        json!({ "intervalSeconds": 45 }),
        json!({ "models": { "claude": "  " } }),
        json!({ "reasoning": { "claude": "-high" } }),
        json!({ "provider": "opencode" }),
    ] {
        put(refused).await.assert_status(422);
    }
    let status: serde_json::Value = get("/api/settings/auto-summaries").await.json();
    assert_eq!(status["settings"], saved);

    // The workbench shows the recap, and turning titles off clears the
    // titles summaries gave.
    let session = async || {
        let workbench: serde_json::Value = get("/api/workbench").await.assert_ok().json();
        workbench["projects"]
            .as_array()
            .expect("projects")
            .iter()
            .find(|project| project["project"]["id"] == "project_alpha")
            .expect("Alpha")["projectSessions"][0]
            .clone()
    };
    let before = session().await;
    assert_eq!(
        before["summary"],
        json!({
            "coverage": "complete",
            "text": "Split the parser.",
            "status": "Writing tests",
            "generatedAt": "2026-12-01T00:01:00.000Z",
            "provider": "codex",
            "model": "gpt-5.6-luna"
        })
    );
    assert_eq!(before["title"], json!("Parser split"));
    // A refused save writes nothing, titles included.
    put(json!({ "titles": false, "provider": "claude" }))
        .await
        .assert_status(422);
    assert_eq!(session().await["title"], json!("Parser split"));
    put(json!({ "titles": false })).await.assert_ok();
    assert_eq!(session().await["title"], json!(null));
    // Another panel's edit to a different field keeps titles off.
    saved["titles"] = json!(false);
    saved["intervalSeconds"] = json!(15);
    put(json!({ "intervalSeconds": 15 }))
        .await
        .assert_exact_json(&saved);
}

#[tokio::test]
async fn renaming_an_agent_updates_its_workbench_title() {
    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
           ('process_1', 'project_personal', 'agent', 'Old name', 'running',
             '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role,
             started_at, display_name, auto_title, mcp_identity, resume_id) values
           ('session_1', 'project_personal', 'process_1', 'codex', 'orchestrator',
             '2026-12-01T00:00:00.000Z', 'Launch title', 'Generated title', 'rename-agent', 'native-thread')",
    )
    .await
    .expect("fixture");

    let data = server._data.path();
    let history = app
        .history
        .start(
            app,
            data,
            &patterm_server::history::HistoryHome::Isolated(data.join("home")),
            false,
        )
        .await
        .expect("history");
    history
        .history
        .writer()
        .upsert_conversation(&patterm_history::NewConversation {
            id: "history_thread".into(),
            provider: "codex".into(),
            provider_conversation_id: Some("native-thread".into()),
            project_id: Some("project_personal".into()),
            title: Some("Native title".into()),
            status: "imported".into(),
            metadata: "{}".into(),
            created_at: "2026-12-01T00:00:00Z".into(),
            imported_at: "2026-12-01T00:00:00Z".into(),
            ..Default::default()
        })
        .await
        .expect("imported conversation");
    let socket = data.join("mcp.sock");
    let mcp = patterm_server::mcp::McpSocket::start(&socket, app.0.clone()).expect("MCP socket");
    let agent_rename = async |name: &str| {
        mcp_request(
            &socket,
            &json!({ "tool": "session_rename", "identity": "rename-agent", "args": { "name": name } }),
        )
        .await
    };
    let read = async || {
        let workbench: serde_json::Value = app
            .get("/api/workbench")
            .header("host", HOST)
            .await
            .assert_ok()
            .json();
        workbench
    };
    let before = read().await;
    assert_eq!(
        before["projects"][0]["projectSessions"][0]["title"],
        "Launch title"
    );
    assert_eq!(
        agent_rename("Agent's title").await,
        json!({ "result": { "renamed": true } })
    );
    assert_eq!(
        agent_rename("Agent's next title").await,
        json!({ "result": { "renamed": true } })
    );
    app.put("/api/settings/auto-summaries")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "titles": false }))
        .await
        .assert_ok();
    assert_eq!(
        read().await["projects"][0]["projectSessions"][0]["title"],
        "Agent's next title"
    );
    app.put("/api/processes/process_1/name")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "name": "Owner's title" }))
        .await
        .assert_ok();
    let after = read().await;
    assert_eq!(
        after["projects"][0]["projectSessions"][0]["title"],
        "Owner's title"
    );
    assert!(after["version"].as_u64().unwrap() > before["version"].as_u64().unwrap());
    assert_eq!(
        agent_rename("Attempt to override").await,
        json!({ "result": { "renamed": false, "reason": "user_override" } })
    );
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let page: serde_json::Value = app
                .get("/api/history/conversations/history_thread")
                .header("host", HOST)
                .await
                .assert_ok()
                .json();
            if page["conversation"]["title"] == "Owner's title" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("history receives the owner's title");
    mcp.stop();
    history.stop().await;
}

#[derive(serde::Deserialize)]
struct Args {
    process_id: String,
    #[serde(default)]
    ms: u64,
}

/// Throwaway operations that wait `ms`, so the lanes show in reply order.
fn lane_operations() -> Operations {
    async fn wait(args: &Args, done: &'static str) -> AppResult<&'static str> {
        tokio::time::sleep(std::time::Duration::from_millis(args.ms)).await;
        Ok(done)
    }
    let mut operations = Operations::default();
    operations
        .add(
            "subscribe",
            Lane::Ordered,
            Access::Any,
            async |caller: Caller, args: Args| {
                caller.sockets.subscribe(caller.client, &args.process_id)
            },
        )
        .add(
            "take",
            Lane::Ordered,
            Access::Any,
            async |caller: Caller, args: Args| {
                caller.sockets.take_control(caller.client, &args.process_id)
            },
        )
        .add(
            "write",
            Lane::Ordered,
            Access::Controller,
            async |_: Caller, args: Args| wait(&args, "wrote").await,
        )
        .add(
            "send",
            Lane::Interruptible,
            Access::Controller,
            async |_: Caller, args: Args| wait(&args, "sent").await,
        )
        .add(
            "stop",
            Lane::Interrupt,
            Access::Controller,
            async |_: Caller, args: Args| wait(&args, "stopped").await,
        )
        .add(
            "read",
            Lane::Concurrent,
            Access::Any,
            async |_: Caller, args: Args| wait(&args, "read").await,
        );
    operations
}

type Stream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Client {
    stream: Stream,
    next_id: u64,
    events: Vec<serde_json::Value>,
}

impl Client {
    async fn connect(
        port: u16,
        origin: Option<&str>,
    ) -> Result<Self, tokio_tungstenite::tungstenite::Error> {
        Self::connect_with_cookie(port, origin, None).await
    }

    async fn connect_with_cookie(
        port: u16,
        origin: Option<&str>,
        cookie: Option<&str>,
    ) -> Result<Self, tokio_tungstenite::tungstenite::Error> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
        let mut request = format!("ws://127.0.0.1:{port}/api/events")
            .into_client_request()
            .expect("request");
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().expect("origin"));
        }
        if let Some(cookie) = cookie {
            request
                .headers_mut()
                .insert("cookie", cookie.parse().expect("cookie"));
        }
        let (stream, _) = tokio_tungstenite::connect_async(request).await?;
        Ok(Self {
            stream,
            next_id: 0,
            events: Vec::new(),
        })
    }

    async fn send(&mut self, channel: &str, args: serde_json::Value) -> u64 {
        use futures_util::SinkExt as _;
        self.next_id += 1;
        let request = json!({ "id": self.next_id, "channel": channel, "args": args });
        self.stream
            .send(Message::Text(request.to_string().into()))
            .await
            .expect("send");
        self.next_id
    }

    /// The next message, or `None` once the server has closed the socket.
    async fn message(&mut self) -> Option<Message> {
        use futures_util::StreamExt as _;
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), self.stream.next())
            .await
            .expect("the server answers within 5 s");
        next.and_then(Result::ok)
    }

    /// The next `count` replies in arrival order; events go to `events`.
    async fn replies(&mut self, count: usize) -> Vec<serde_json::Value> {
        let mut replies = Vec::new();
        while replies.len() < count {
            let text = match self.message().await {
                Some(Message::Text(text)) => text,
                Some(Message::Close(_)) | None => panic!("the socket closed with replies due"),
                Some(_) => continue,
            };
            let message: serde_json::Value = serde_json::from_str(&text).expect("JSON");
            if message.get("event").is_some() {
                self.events.push(message);
            } else {
                replies.push(message);
            }
        }
        replies
    }

    async fn call(&mut self, channel: &str, args: serde_json::Value) -> serde_json::Value {
        let id = self.send(channel, args).await;
        let reply = self.replies(1).await.remove(0);
        assert_eq!(reply["id"], id);
        reply
    }

    /// Reads to the end. Returns the close code the server sent, if any.
    async fn close_code(&mut self) -> Option<u16> {
        loop {
            match self.message().await {
                Some(Message::Close(frame)) => return frame.map(|frame| frame.code.into()),
                Some(_) => {}
                None => return None,
            }
        }
    }
}

use tokio_tungstenite::tungstenite::Message;

fn ids(replies: &[serde_json::Value]) -> Vec<u64> {
    replies
        .iter()
        .map(|reply| reply["id"].as_u64().expect("id"))
        .collect()
}

#[tokio::test]
async fn the_socket_keeps_its_lanes_gate_and_bounds() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let origin = format!("http://127.0.0.1:{port}");
    let mut operations = lane_operations();
    operations.add(
        "patterm:agent:subscribe",
        Lane::Concurrent,
        Access::Any,
        async |caller: Caller, args: serde_json::Value| -> AppResult<bool> {
            let id = args["process_id"].as_str().unwrap();
            if args["subscribed"] == true {
                // Simulate resolving a peer before membership is applied.
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                caller.sockets.subscribe(caller.client, id)
            } else {
                caller.sockets.unsubscribe(caller.client, id);
                Ok(false)
            }
        },
    );
    // An agent write, counted so a refused one is never replayed.
    static AGENT_SENDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    operations.add(
        "patterm:agent:send",
        Lane::Interruptible,
        Access::Controller,
        async |_: Caller, args: serde_json::Value| -> AppResult<serde_json::Value> {
            AGENT_SENDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(json!({ "attachments": args["attachments"].clone() }))
        },
    );
    let server = server_with(port, None, Some(operations)).await;
    let app = &server.app;
    let router = app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    let p = |extra: serde_json::Value| {
        let mut args = json!({ "process_id": "process_1" });
        args.as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        args
    };

    // A socket's requests write, so it needs an Origin, and this one.
    assert!(Client::connect(port, None).await.is_err());
    assert!(
        Client::connect(port, Some("http://evil.example"))
            .await
            .is_err()
    );
    let mut a = Client::connect(port, Some(&origin)).await.expect("a");
    let mut b = Client::connect(port, Some(&origin)).await.expect("b");

    let unknown = a.call("nope", json!({})).await;
    assert_eq!(unknown["error"], "Unknown operation");
    assert_eq!(
        a.call("write", json!({})).await["error"],
        "process_id is required"
    );

    // A quick Back must leave the agent free even if the opening request is slow.
    // The independent read must stay concurrent.
    let channel = "patterm:agent:subscribe";
    let enter = a
        .send(
            channel,
            json!({"process_id":"process_quick","subscribed":true}),
        )
        .await;
    let leave = a
        .send(
            channel,
            json!({"process_id":"process_quick","subscribed":false}),
        )
        .await;
    let read = a.send("read", p(json!({}))).await;
    assert_eq!(ids(&a.replies(3).await), vec![read, enter, leave]);
    assert!(!app.sockets.controlled("process_quick"));
    assert!(!app.sockets.subscribed("process_quick"));
    a.events.clear();

    // The first subscriber controls; others are refused until they take over.
    assert_eq!(a.call("subscribe", p(json!({}))).await["result"], true);
    assert_eq!(b.call("subscribe", p(json!({}))).await["result"], false);
    assert_eq!(
        b.call("write", p(json!({}))).await["error"],
        "Take control of this terminal first"
    );
    assert_eq!(a.call("write", p(json!({}))).await["result"], "wrote");
    b.call("take", p(json!({}))).await;
    assert_eq!(
        a.call("write", p(json!({}))).await["error"],
        "Take control of this terminal first"
    );
    let lost = json!({ "event": "terminal-control", "payload": { "processId": "process_1", "controlling": false } });
    assert!(a.events.contains(&lost), "{:?}", a.events);
    assert!(b.events.contains(&lost), "the gate corrects a stale client");

    // An agent's refusal names the agent, and still corrects the stale
    // client first so it can offer Take control. Taking over is explicit,
    // and the refused prompt with its attachment is not replayed.
    a.events.clear();
    b.events.clear();
    let image = json!([{ "path": "/uploads/shot.png", "name": "shot.png", "mime": "image/png" }]);
    let prompt = p(json!({ "message_id": "m1", "text": "look", "attachments": image }));
    let refused = a.call("patterm:agent:send", prompt.clone()).await;
    assert_eq!(refused["error"], "Take control of this agent first");
    assert!(a.events.contains(&lost), "{:?}", a.events);
    assert_eq!(AGENT_SENDS.load(std::sync::atomic::Ordering::SeqCst), 0);
    a.call("take", p(json!({}))).await;
    let gained = json!({ "event": "terminal-control", "payload": { "processId": "process_1", "controlling": true } });
    assert!(a.events.contains(&gained), "{:?}", a.events);
    b.call("read", p(json!({}))).await;
    assert!(
        b.events.contains(&lost),
        "the old owner sees it is observing"
    );
    assert_eq!(
        AGENT_SENDS.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "taking control does not replay the refused prompt"
    );
    let sent = a.call("patterm:agent:send", prompt).await;
    assert_eq!(sent["result"]["attachments"], image, "{sent:?}");
    assert_eq!(AGENT_SENDS.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        b.call("patterm:agent:send", p(json!({}))).await["error"],
        "Take control of this agent first"
    );
    b.call("take", p(json!({}))).await;
    a.call("read", p(json!({}))).await;
    assert!(a.events.contains(&lost), "{:?}", a.events);
    a.events.clear();
    b.events.clear();

    // Stop overtakes its Send, and the Send waits for it.
    let send = b.send("send", p(json!({ "ms": 500 }))).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let stop = b.send("stop", p(json!({}))).await;
    assert_eq!(ids(&b.replies(2).await), [stop, send]);

    // A second Stop while one runs is refused.
    let send = b.send("send", p(json!({ "ms": 500 }))).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let stop = b.send("stop", p(json!({ "ms": 200 }))).await;
    let again = b.send("stop", p(json!({}))).await;
    let replies = b.replies(3).await;
    assert_eq!(ids(&replies), [again, stop, send]);
    assert_eq!(replies[0]["error"], "Stop is already in progress");

    // With other work queued behind the Send, Stop waits its turn.
    let send = b.send("send", p(json!({ "ms": 300 }))).await;
    let write = b.send("write", p(json!({}))).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let stop = b.send("stop", p(json!({}))).await;
    assert_eq!(ids(&b.replies(3).await), [send, write, stop]);

    // Four reads run beside the ordered lane; the fifth waits in it.
    let send = b.send("send", p(json!({ "ms": 500 }))).await;
    let mut reads = Vec::new();
    for _ in 0..5 {
        reads.push(b.send("read", p(json!({ "ms": 100 }))).await);
    }
    let order = ids(&b.replies(6).await);
    assert_eq!(order[4..], [send, reads[4]], "{order:?}");

    // A process that's slow to answer holds up only its own requests.
    let other = json!({ "process_id": "process_2" });
    b.call("take", other.clone()).await;
    let send = b.send("send", p(json!({ "ms": 500 }))).await;
    let queued = b.send("write", p(json!({}))).await;
    let write = b.send("write", other).await;
    assert_eq!(ids(&b.replies(3).await), [write, send, queued]);

    // Workbench changes reach every client as one patch, against the
    // snapshot a client loaded.
    app.get("/api/workbench")
        .header("host", format!("127.0.0.1:{port}"))
        .await
        .assert_ok();
    a.events.clear();
    b.events.clear();
    app.put("/api/settings/sidebar")
        .header("host", format!("127.0.0.1:{port}"))
        .header("origin", &origin)
        .json(json!({ "projects": ["x"] }))
        .await
        .assert_ok();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    for client in [&mut a, &mut b] {
        client.send("nope", json!({})).await;
        client.replies(1).await;
        let [patch] = client.events.as_slice() else {
            panic!("expected one event, got {:?}", client.events);
        };
        assert_eq!(patch["event"], "workbench-patch");
        assert_eq!(
            patch["payload"]["changes"]["sidebarState"]["projects"],
            json!(["x"])
        );
    }

    // A binary message, or more than 128 pending requests, drops the client.
    let mut binary = Client::connect(port, Some(&origin)).await.expect("binary");
    {
        use futures_util::SinkExt as _;
        binary
            .stream
            .send(Message::Binary(vec![1, 2, 3].into()))
            .await
            .expect("send");
    }
    assert_eq!(binary.close_code().await, None);
    let mut flood = Client::connect(port, Some(&origin)).await.expect("flood");
    flood
        .call("subscribe", json!({ "process_id": "process_9" }))
        .await;
    for _ in 0..140 {
        flood
            .send("send", json!({ "process_id": "process_9", "ms": 1000 }))
            .await;
    }
    assert_eq!(flood.close_code().await, None);

    // Setting a password closes every socket with 4001.
    app.post("/api/access/password")
        .header("host", format!("127.0.0.1:{port}"))
        .header("origin", &origin)
        .json(json!({ "password": "correct horse battery" }))
        .await
        .assert_ok();
    assert_eq!(a.close_code().await, Some(4001));
    assert_eq!(b.close_code().await, Some(4001));
}

/// A one-pixel PNG.
const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jA1sAAAAASUVORK5CYII=";

#[tokio::test]
async fn projects_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let folders = tempfile::tempdir().expect("folders");
    let root = folders.path().to_str().expect("UTF-8").to_owned();
    let repo = format!("{root}/repo");
    std::fs::create_dir(&repo).expect("repo");
    std::fs::write(
        format!("{repo}/logo.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#,
    )
    .expect("logo");

    let get = |path: String| app.get(path).header("host", HOST);
    let send = |method: &str, path: String, body: serde_json::Value| {
        let request = match method {
            "POST" => app.post(path),
            "PUT" => app.put(path),
            _ => app.delete(path),
        };
        request
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };
    // Personal is listed while it's the only project.
    let listed: serde_json::Value = get("/api/projects".into()).await.assert_ok().json();
    assert_eq!(listed[0]["id"], "project_personal");
    assert_eq!(listed[0]["kind"], "personal");
    assert_eq!(listed.as_array().map(Vec::len), Some(1));
    let workbench: serde_json::Value = get("/api/workbench".into()).await.assert_ok().json();
    let version = workbench["version"].as_u64().expect("version");
    assert!(workbench["epoch"].is_string());
    let mut shown = listed[0].clone();
    shown["contextRevision"] = json!(0);
    assert_eq!(workbench["projects"][0]["project"], shown);
    assert_eq!(
        workbench["sidebarState"],
        json!({ "projects": [], "sections": [], "knownProjects": [], "knownSections": [] })
    );

    let created: serde_json::Value = send("POST", "/api/projects".into(), json!({ "path": repo }))
        .await
        .assert_ok()
        .json();
    let id = created["project"]["id"].as_str().expect("id").to_owned();
    assert!(id.starts_with("project_"));
    assert_eq!(
        created,
        json!({
            "project": {
                "id": id, "name": "repo", "path": repo, "logo": null, "kind": "workspace",
                "snoozedUntil": null
            },
            "existed": false,
            "createdDirectory": false
        })
    );
    // The same folder, spelt differently, is the same project.
    send(
        "POST",
        "/api/projects".into(),
        json!({ "path": format!("{root}/./repo/../repo/") }),
    )
    .await
    .assert_ok()
    .assert_json_path("existed", true)
    .assert_json_path("project.id", id.as_str());
    send(
        "POST",
        "/api/projects".into(),
        json!({ "path": format!("{root}/made"), "name": "Made", "createDirectory": true }),
    )
    .await
    .assert_ok()
    .assert_json_path("createdDirectory", true)
    .assert_json_path("project.name", "Made");
    for (body, message) in [
        (
            json!({ "path": "repo" }),
            "path must be absolute or start with ~/: repo".to_owned(),
        ),
        (
            json!({ "path": format!("{root}/missing") }),
            format!("path does not exist: {root}/missing"),
        ),
        (
            json!({ "path": format!("{repo}/logo.svg") }),
            format!("path is not a directory: {repo}/logo.svg"),
        ),
        (
            json!({ "path": format!("{root}/no/such"), "createDirectory": true }),
            format!("parent directory does not exist: {root}/no"),
        ),
    ] {
        send("POST", "/api/projects".into(), body)
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": message }));
    }

    // Personal is hidden once there are workspace projects.
    let listed: serde_json::Value = get("/api/projects".into()).await.assert_ok().json();
    let names: Vec<&str> = listed
        .as_array()
        .expect("list")
        .iter()
        .map(|project| project["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["repo", "Made"]);
    let workbench: serde_json::Value = get("/api/workbench".into()).await.assert_ok().json();
    assert!(workbench["version"].as_u64().expect("version") > version);

    let project = format!("/api/projects/{id}");
    send(
        "PUT",
        format!("{project}/name"),
        json!({ "name": "  Renamed  " }),
    )
    .await
    .assert_ok()
    .assert_json_path("name", "Renamed");
    send("PUT", format!("{project}/name"), json!({ "name": " " }))
        .await
        .assert_status(422);

    let candidates: serde_json::Value = get(format!("{project}/logo-candidates"))
        .await
        .assert_ok()
        .json();
    assert_eq!(candidates["candidates"][0]["path"], "logo.svg");
    assert!(
        candidates["candidates"][0]["dataUrl"]
            .as_str()
            .is_some_and(|url| url.starts_with("data:image/svg+xml;base64,"))
    );
    send("PUT", format!("{project}/logo"), json!({ "logo": PNG }))
        .await
        .assert_ok()
        .assert_json_path("logo", PNG);
    // A body without the field mustn't remove the logo.
    send("PUT", format!("{project}/logo"), json!({}))
        .await
        .assert_status(422);
    send(
        "PUT",
        format!("{project}/logo"),
        json!({ "logo": PNG.replace("png", "jpeg") }),
    )
    .await
    .assert_status(422)
    .assert_exact_json(json!({ "message": "Logo content does not match its type" }));
    send("PUT", format!("{project}/logo"), json!({ "logo": null }))
        .await
        .assert_ok()
        .assert_json_path("logo", serde_json::Value::Null);

    send("DELETE", "/api/projects/project_personal".into(), json!({}))
        .await
        .assert_status(422);
    send("DELETE", project.clone(), json!({}))
        .await
        .assert_status(204);
    send("DELETE", project, json!({}))
        .await
        .assert_status(404)
        .assert_exact_json(json!({ "message": format!("unknown project {id}") }));
}

/// A `tailscale` CLI that records its calls: `status` reports a connected
/// machine, and `serve status` the given Serve configuration.
fn fake_tailscale(serve: serde_json::Value) -> (Tailscale, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&calls);
    let tailscale = Tailscale::with_runner(move |args: Vec<String>| {
        let command = args.join(" ");
        log.lock().expect("calls").push(command.clone());
        let serve = serve.clone();
        async move {
            Ok(match command.as_str() {
                "status --json" => json!({
                    "BackendState": "Running",
                    "Self": { "DNSName": "box.tail1234.ts.net.", "UserID": 7 },
                    "User": { "7": { "LoginName": "owner@example.com" } }
                })
                .to_string(),
                "serve status --json" => serve.to_string(),
                _ => String::new(),
            })
        }
    });
    (tailscale, calls)
}

/// A server on any data directory but the installed service's, such as an
/// import rehearsal's, never runs `tailscale` even when its copied setting
/// asks for Tailscale access.
#[tokio::test]
async fn remote_access_leaves_tailscale_alone_off_the_service_directory() {
    let data = tempfile::tempdir().expect("data directory");
    let config = ServerConfig {
        data_dir: data.path().to_path_buf(),
        port: PORT,
        public_origin: ORIGIN.to_owned(),
        owner_login: None,
        renderer_dir: data.path().join("renderer"),
        app_root: data.path().join("app"),
        browser_idle_retire: None,
        service_data_dir: false,
        listen: vec![[127, 0, 0, 1].into()],
        host_binary: data.path().join("patterm-host"),
        mcp_binary: data.path().join("patterm-mcp"),
        history_home: patterm_server::history::HistoryHome::Isolated(data.path().join("home")),
        origin_from_env: false,
        supervised: false,
    };
    let (tailscale, calls) = fake_tailscale(json!({}));
    let machine = remote::machine_addresses();
    for mode in [RemoteAccessMode::Tailscale, RemoteAccessMode::Local] {
        let access = RemoteAccess {
            mode,
            bind: None,
            owner_login: Some("owner@example.com".into()),
        };
        let plan = remote::plan(Some(&access), false, &config, &tailscale, &machine).await;
        assert_eq!(
            (plan.mode, plan.origin.as_str(), plan.route.clone()),
            (RemoteAccessMode::Local, ORIGIN, None)
        );
        assert_eq!(remote::apply_route(&plan, PORT, &tailscale).await, None);
    }
    assert!(calls.lock().expect("calls").is_empty());
}

#[tokio::test]
async fn without_an_owner_tailscale_logins_are_refused_only_on_loopback() {
    let Server { app, _data: data } = server(None).await;
    let mut config = app.config.clone();
    app.db.close().await;
    drop(app);

    for (public, expected) in [
        (ORIGIN, 403),
        ("http://[::1]:48019", 403),
        ("https://box.tail1234.ts.net", 200),
        ("http://192.0.2.1:48019", 200),
    ] {
        config.public_origin = public.into();
        let access = ServerAccess::load(data.path()).expect("access");
        let app = TestApp(
            AppState::build(config.clone(), access, AppOverrides::default())
                .await
                .expect("build"),
        );
        for origin in config.allowed_origins() {
            let host = patterm_server::config::host_of(&origin);
            let status = if origin == public { expected } else { 403 };
            let read = || app.get("/api/settings/sidebar").header("host", host);
            let write = || {
                app.put("/api/settings/sidebar")
                    .header("host", host)
                    .header("origin", &origin)
                    .json(json!({ "projects": [] }))
            };
            read().await.assert_status(200);
            write().await.assert_status(200);
            for request in [read(), write()] {
                let response = request
                    .header("tailscale-user-login", "stranger@example.com")
                    .await;
                assert_eq!(response.status(), status, "{host}");
            }
        }
    }
}

#[tokio::test]
async fn only_me_checks_loopback_logins_even_if_tailscale_starts_late() {
    let Server { app, _data: data } = server(Some(json!({
        "version": 1, "password": null, "secret": NODE_SECRET,
        "remote": { "mode": "tailscale", "owner_login": "owner@example.com" }
    })))
    .await;
    let mut config = app.config.clone();
    config.service_data_dir = true;
    app.db.close().await;
    drop(app);

    let (running, _) = fake_tailscale(json!({}));
    let starting = Tailscale::with_runner(|_| async {
        Ok(
            json!({ "BackendState": "Starting", "Self": { "DNSName": "box.tail1234.ts.net." } })
                .to_string(),
        )
    });
    let down = Tailscale::with_runner(|_| async { Err("daemon down".into()) });
    for (state, tailscale) in [("running", running), ("starting", starting), ("down", down)] {
        let access = ServerAccess::load(data.path()).expect("reload access");
        let mut config = config.clone();
        let plan = remote::plan(
            access.remote_access().as_ref(),
            access.password_set(),
            &config,
            &tailscale,
            &[],
        )
        .await;
        config.apply(&plan);
        let overrides = AppOverrides {
            tailscale: Some(tailscale),
            ..Default::default()
        };
        let app = TestApp(
            AppState::build(config, access, overrides)
                .await
                .expect("build"),
        );

        for host in [HOST, &format!("localhost:{PORT}")] {
            let read = || app.get("/api/settings/sidebar").header("host", host);
            let write = || {
                app.put("/api/settings/sidebar")
                    .header("host", host)
                    .header("origin", format!("http://{host}"))
                    .json(json!({ "projects": [] }))
            };
            read().await.assert_status(200);
            write().await.assert_status(200);
            for request in [read(), write()] {
                let response = request
                    .header("tailscale-user-login", "stranger@example.com")
                    .await;
                assert_eq!(response.status(), 403, "{state} {host}");
            }
        }
    }
}

#[tokio::test]
async fn remote_access_plans_routes_and_owner_checks() {
    let data = tempfile::tempdir().expect("data directory");
    let mut config = ServerConfig {
        data_dir: data.path().to_path_buf(),
        port: PORT,
        public_origin: ORIGIN.to_owned(),
        owner_login: None,
        renderer_dir: data.path().join("renderer"),
        app_root: data.path().join("app"),
        browser_idle_retire: None,
        service_data_dir: true,
        listen: vec![[127, 0, 0, 1].into()],
        host_binary: data.path().join("patterm-host"),
        mcp_binary: data.path().join("patterm-mcp"),
        history_home: patterm_server::history::HistoryHome::Isolated(data.path().join("home")),
        origin_from_env: false,
        supervised: false,
    };
    let (tailscale, calls) = fake_tailscale(json!({}));
    let down = Tailscale::with_runner(|_| async {
        Err("tailscale status --json failed: not running".to_owned())
    });
    let machine = remote::machine_addresses();
    let tailnet = RemoteAccess {
        mode: RemoteAccessMode::Tailscale,
        bind: None,
        owner_login: Some("owner@example.com".into()),
    };
    let local = RemoteAccess {
        mode: RemoteAccessMode::Local,
        bind: None,
        owner_login: None,
    };

    // Without the setting, this machine only, and the route is left alone.
    let plan = remote::plan(None, false, &config, &tailscale, &machine).await;
    assert_eq!(
        (plan.mode, plan.origin.as_str(), plan.route.clone()),
        (RemoteAccessMode::Local, ORIGIN, None)
    );
    // A server set up before the setting keeps its tailnet origin and owner.
    let legacy = ServerConfig {
        public_origin: "https://box.tail1234.ts.net".into(),
        owner_login: Some("owner@example.com".into()),
        origin_from_env: true,
        ..config.clone()
    };
    let plan = remote::plan(None, false, &legacy, &tailscale, &machine).await;
    assert_eq!(
        (
            plan.mode,
            plan.origin.as_str(),
            plan.owner_login.as_deref(),
            plan.route.clone()
        ),
        (
            RemoteAccessMode::Tailscale,
            "https://box.tail1234.ts.net",
            Some("owner@example.com"),
            None
        )
    );
    // Chosen here: serve through Tailscale, with its owner.
    let plan = remote::plan(Some(&tailnet), false, &config, &tailscale, &machine).await;
    assert_eq!(
        (plan.origin.as_str(), plan.owner_login.as_deref()),
        ("https://box.tail1234.ts.net", Some("owner@example.com"))
    );
    assert_eq!(
        plan.route,
        Some((RouteAction::Ensure, "box.tail1234.ts.net".to_owned()))
    );
    // Tailscale down, or network mode without a password or a missing
    // address: this machine only, with a warning.
    let plan = remote::plan(Some(&tailnet), false, &config, &down, &machine).await;
    assert_eq!(
        (plan.mode, plan.route.clone()),
        (RemoteAccessMode::Local, None)
    );
    assert!(
        plan.warnings[0].starts_with("Tailscale access is off: "),
        "{:?}",
        plan.warnings
    );
    let network = RemoteAccess {
        mode: RemoteAccessMode::Network,
        bind: Some("192.0.2.7".into()),
        owner_login: None,
    };
    let plan = remote::plan(Some(&network), false, &config, &tailscale, &machine).await;
    assert_eq!(
        plan.warnings,
        ["Network access is off because no password is set."]
    );
    let plan = remote::plan(Some(&network), true, &config, &tailscale, &machine).await;
    assert_eq!(
        plan.warnings,
        ["Network access is off because this machine no longer has the address 192.0.2.7."]
    );
    let plan = remote::plan(
        Some(&network),
        true,
        &config,
        &tailscale,
        &["192.0.2.7".parse().expect("address")],
    )
    .await;
    assert_eq!(
        (plan.origin.as_str(), plan.listen.clone()),
        (
            "http://192.0.2.7:48019",
            vec!["192.0.2.7".parse::<std::net::IpAddr>().expect("address")]
        )
    );
    // Leaving Tailscale for this machine removes Patterm's route, if it's ours.
    let plan = remote::plan(Some(&local), false, &config, &tailscale, &machine).await;
    assert_eq!(
        plan.route,
        Some((RouteAction::Remove, "box.tail1234.ts.net".to_owned()))
    );

    // Routes: never over Funnel or someone else's root, added once, and
    // removed only when they point at this server.
    let ours = json!({ "TCP": { "443": { "HTTPS": true } }, "Web": { "box.tail1234.ts.net:443": { "Handlers": { "/": { "Proxy": ORIGIN } } } } });
    let theirs = json!({ "Web": { "box.tail1234.ts.net:443": { "Handlers": { "/": { "Path": "/srv/www" } } } } });
    let funnel = json!({ "AllowFunnel": { "box.tail1234.ts.net:443": true } });
    let ensure = remote::Plan {
        route: Some((RouteAction::Ensure, "box.tail1234.ts.net".into())),
        ..plan.clone()
    };
    let remove = remote::Plan {
        route: Some((RouteAction::Remove, "box.tail1234.ts.net".into())),
        ..plan.clone()
    };
    for (serve, plan, warning, changed) in [
        (
            json!({}),
            &ensure,
            None,
            Some("serve --bg --https=443 --set-path=/ http://127.0.0.1:48019"),
        ),
        (ours.clone(), &ensure, None, None),
        (
            theirs.clone(),
            &ensure,
            Some("Tailscale Serve was not changed: Tailscale already serves something else"),
            None,
        ),
        (
            funnel,
            &ensure,
            Some("Tailscale Serve was not changed: Tailscale Funnel is on"),
            None,
        ),
        (
            ours,
            &remove,
            None,
            Some("serve --https=443 --set-path=/ off"),
        ),
        (theirs, &remove, None, None),
    ] {
        let (fake, log) = fake_tailscale(serve);
        let found = remote::apply_route(plan, PORT, &fake).await;
        match warning {
            Some(warning) => assert!(
                found
                    .as_deref()
                    .is_some_and(|found| found.starts_with(warning)),
                "{found:?}"
            ),
            None => assert_eq!(found, None),
        }
        let changes: Vec<String> = log
            .lock()
            .expect("calls")
            .iter()
            .filter(|call| !call.ends_with("--json"))
            .cloned()
            .collect();
        assert_eq!(
            changes,
            changed.into_iter().map(str::to_owned).collect::<Vec<_>>()
        );
        assert!(
            log.lock()
                .expect("calls")
                .iter()
                .all(|call| !call.contains("funnel")),
            "Funnel is never touched"
        );
    }

    // Settings › Remote access, with the fake CLI and owner checks on a
    // tailnet origin.
    config.public_origin = "https://box.tail1234.ts.net".into();
    config.owner_login = Some("owner@example.com".into());
    let access = ServerAccess::load(data.path()).expect("access");
    let overrides = AppOverrides {
        tailscale: Some(tailscale),
        ..Default::default()
    };
    let app = TestApp(
        AppState::build(config, access, overrides)
            .await
            .expect("build"),
    );
    app.db.migrate().await.expect("migrate");
    {
        let tailnet_host = "box.tail1234.ts.net";
        let as_login = |login: &str| {
            app.get("/api/access/remote")
                .header("host", tailnet_host)
                .header("tailscale-user-login", login)
        };
        as_login("someone@example.com").await.assert_status(403);
        app.get("/api/access/remote")
            .header("host", tailnet_host)
            .header("tailscale-user-login", "owner@example.com")
            .header("tailscale-funnel-request", "?1")
            .await
            .assert_status(403);
        let view: serde_json::Value = as_login("owner@example.com").await.assert_ok().json();
        assert_eq!(view["saved"], json!(null));
        assert_eq!(
            view["running"],
            json!({ "mode": "local", "origin": "https://box.tail1234.ts.net", "warnings": [] })
        );
        assert_eq!(
            view["tailscale"],
            json!({ "hostname": "box.tail1234.ts.net", "owner_login": "owner@example.com" })
        );
        assert_eq!(
            (&view["password_set"], &view["can_restart"]),
            (&json!(false), &json!(false))
        );
        assert!(
            view["addresses"]
                .as_array()
                .is_some_and(|addresses| addresses.iter().all(|address| address != "127.0.0.1"))
        );

        let post = |body: serde_json::Value| {
            app.post("/api/access/remote")
                .header("host", HOST)
                .header("origin", ORIGIN)
                .json(body)
        };
        post(json!({ "mode": "network", "bind": "192.0.2.7" }))
            .await
            .assert_status(422);
        if let Some(address) = remote::machine_addresses().first() {
            post(json!({ "mode": "network", "bind": address.to_string() }))
                .await
                .assert_status(422)
                .assert_exact_json(
                    json!({ "message": "Set a password before opening Patterm to a network" }),
                );
        }
        post(json!({ "mode": "tailscale", "owner_login": "someone@example.com" }))
            .await
            .assert_status(422)
            .assert_exact_json(
                json!({ "message": "Only this machine's own Tailscale login can be the owner" }),
            );
        post(json!({ "mode": "tailscale", "owner_login": "owner@example.com", "extra": 1 }))
            .await
            .assert_status(422);
        let saved: serde_json::Value = post(json!({ "mode": "tailscale", "bind": "10.0.0.1", "owner_login": " owner@example.com " }))
            .await
            .assert_ok()
            .json();
        assert_eq!(
            saved["saved"],
            json!({ "mode": "tailscale", "bind": null, "owner_login": "owner@example.com" })
        );
        assert_eq!(saved["restarting"], json!(false));
        let stored: serde_json::Value = serde_json::from_slice(
            &std::fs::read(data.path().join("server-access.json")).expect("server-access.json"),
        )
        .expect("JSON");
        assert_eq!(stored["remote"], saved["saved"]);
        // Saving changes nothing in Tailscale Serve: routes change at start.
        assert!(
            calls
                .lock()
                .expect("calls")
                .iter()
                .all(|call| call.ends_with("--json"))
        );
    }
    // A stored setting that isn't valid is refused, as TypeScript refused it.
    let mut stored: serde_json::Value = serde_json::from_slice(
        &std::fs::read(data.path().join("server-access.json")).expect("file"),
    )
    .expect("JSON");
    stored["remote"] = json!({ "mode": "everywhere" });
    std::fs::write(data.path().join("server-access.json"), stored.to_string()).expect("write");
    assert!(ServerAccess::load(data.path()).is_err());
}

/// Signs like minisign before 0.11 (unhashed "Ed"), with a key made for the
/// test: minisign's own format, which `minisign-verify` reads.
struct Signer {
    key: ring::signature::Ed25519KeyPair,
    id: [u8; 8],
}

impl Signer {
    fn new() -> Self {
        let pkcs8 =
            ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .expect("key");
        Self {
            key: ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("key"),
            id: *b"patterm!",
        }
    }

    fn public_key(&self) -> String {
        use base64::Engine as _;
        use ring::signature::KeyPair as _;
        base64::engine::general_purpose::STANDARD
            .encode([b"Ed".as_slice(), &self.id, self.key.public_key().as_ref()].concat())
    }

    fn sign(&self, contents: &[u8], trusted: &str) -> String {
        use base64::Engine as _;
        let base64 = base64::engine::general_purpose::STANDARD;
        let signature = self.key.sign(contents);
        let global = self
            .key
            .sign(&[signature.as_ref(), trusted.as_bytes()].concat());
        format!(
            "untrusted comment: test\n{}\ntrusted comment: {trusted}\n{}\n",
            base64.encode([b"Ed".as_slice(), &self.id, signature.as_ref()].concat()),
            base64.encode(global.as_ref())
        )
    }
}

/// A release manifest as `scripts/release/manifest.mjs` writes it.
fn release_manifest(version: &str, platforms: &[&str]) -> Vec<u8> {
    let mut body = json!({ "version": version, "prerelease": version.contains('-'), "commit": "0".repeat(40), "published_at": "2026-10-14T00:00:00Z" });
    for platform in platforms {
        body[*platform] = json!(format!("patterm-{version}-{platform}.tar.gz"));
        body[format!("{platform}-sha256")] = json!("a".repeat(64));
    }
    format!(
        "{}\n",
        serde_json::to_string_pretty(&body).expect("manifest")
    )
    .into_bytes()
}

#[tokio::test]
async fn updates_check_signed_releases_and_plan_the_installer() {
    use patterm_server::updates::{self, Updates};

    // Version order, from semver.org item 11 plus multi-digit numbers.
    let order = [
        "1.0.0-alpha",
        "1.0.0-alpha.1",
        "1.0.0-alpha.beta",
        "1.0.0-beta",
        "1.0.0-beta.2",
        "1.0.0-beta.11",
        "1.0.0-rc.1",
        "1.0.0",
        "1.0.1",
        "1.2.0",
        "1.10.0",
        "2.0.0",
    ];
    for (i, a) in order.iter().enumerate() {
        for (j, b) in order.iter().enumerate() {
            assert_eq!(updates::compare_versions(a, b), i.cmp(&j), "{a} vs {b}");
        }
    }

    // minisign 0.11's prehashed signatures, and older ones, from the
    // fixtures the TypeScript tests used.
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/minisign");
    let read = |name: &str| std::fs::read_to_string(fixtures.join(name)).expect("fixture");
    let fixture_key = read("test.pub")
        .trim()
        .lines()
        .last()
        .expect("key")
        .to_owned();
    let body = read("manifest.json");
    for signature in ["manifest.json.minisig", "manifest.json.legacy.minisig"] {
        // Signed, but not a release manifest.
        assert_eq!(
            updates::parse_manifest(&fixture_key, body.as_bytes(), &read(signature), None),
            Err("the release manifest is malformed".into())
        );
    }
    assert_eq!(
        updates::parse_manifest(
            &fixture_key,
            body.replace("1.2.0", "9.9.9").as_bytes(),
            &read("manifest.json.minisig"),
            None
        ),
        Err("Signature verification failed".into())
    );
    let other = Signer::new();
    assert_eq!(
        updates::parse_manifest(
            &fixture_key,
            body.as_bytes(),
            &other.sign(body.as_bytes(), "patterm 1.2.0"),
            None
        )
        .map(|_| ()),
        Err("The signature was made with a different key".into())
    );

    // A release package has a BUILD file and its signing key; a source tree
    // has neither.
    let packages = tempfile::tempdir().expect("packages");
    let root = packages.path().join("versions/1.2.0");
    std::fs::create_dir_all(root.join("scripts")).expect("scripts");
    assert_eq!(updates::detect_for(&root, "linux", "x64"), None);
    std::fs::write(root.join("BUILD"), "version=1.2.0\ncommit=abc\n").expect("BUILD");
    assert_eq!(updates::detect_for(&root, "linux", "x64"), None);
    let key = Signer::new();
    std::fs::write(
        root.join("scripts/minisign.pub"),
        format!(
            "untrusted comment: minisign public key\n{}\n",
            key.public_key()
        ),
    )
    .expect("key");
    let install = updates::detect_for(&root, "linux", "x64").expect("a release install");
    assert_eq!(
        (
            install.platform,
            install.arch.as_str(),
            install.version.as_str()
        ),
        ("linux", "x64", "1.2.0")
    );
    assert_eq!(updates::detect_for(&root, "freebsd", "x64"), None);

    // The installer runs in its own systemd unit, only under the service,
    // and only for an install the release installer made.
    let env = |name: &str| (name == "PATTERM_PORT").then(|| "8787".to_owned());
    let staged = updates::StagedRelease {
        version: "1.3.0".into(),
        sha256: "a".repeat(64),
        package: packages.path().join("patterm-1.3.0-linux-x64.tar.gz"),
        manifest: packages.path().join("manifest.json"),
        signature: packages.path().join("manifest.json.minisig"),
    };
    let plan =
        updates::installer_plan(&install, &staged, true, &env, "patterm-update-1").expect("a plan");
    assert_eq!(plan.command, "systemd-run");
    assert_eq!(
        plan.args,
        [
            "--user".to_owned(),
            "--quiet".into(),
            "--unit=patterm-update-1".into(),
            format!("--setenv=PATTERM_HOME={}", packages.path().display()),
            "--setenv=PATTERM_PORT=8787".into(),
            root.join("scripts/install-release.sh")
                .display()
                .to_string(),
            "--version".into(),
            "1.3.0".into(),
            "--update".into(),
            "--sha256".into(),
            "a".repeat(64),
            "--package".into(),
            staged.package.display().to_string(),
            "--manifest".into(),
            staged.manifest.display().to_string(),
            "--signature".into(),
            staged.signature.display().to_string(),
        ]
    );
    assert_eq!(plan.log, "journalctl --user -u patterm-update-1");
    assert_eq!(updates::installer_plan(&install, &staged, false, &env, "u").map(|_| ()), Err("This server is not running as the patterm service. Update it with install.sh --update.".into()));
    let loose = updates::ReleaseInstall {
        root: packages.path().join("1.2.0"),
        ..install.clone()
    };
    assert_eq!(
        updates::installer_plan(&loose, &staged, true, &env, "u").map(|_| ()),
        Err("This server was not installed by the release installer.".into())
    );
    let mac = updates::ReleaseInstall {
        platform: "macos",
        ..install.clone()
    };
    let plan = updates::installer_plan(&mac, &staged, true, &env, "u").expect("a plan");
    assert_eq!(
        plan.command,
        root.join("target/release/patterm-service")
            .display()
            .to_string()
    );
    assert_eq!(plan.args[..3], ["job", "--unit", "u"]);
    let other = updates::ReleaseInstall {
        platform: "freebsd",
        ..install.clone()
    };
    assert_eq!(
        updates::installer_plan(&other, &staged, true, &env, "u").map(|_| ()),
        Err("Update this server with its installer.".into())
    );

    // A fake GitHub: release assets by URL, and the release listing.
    let files: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>> = Arc::default();
    let requests: Arc<Mutex<Vec<String>>> = Arc::default();
    let publish = |version: &str, latest: bool, trusted: Option<&str>, tamper: bool| {
        let body = release_manifest(version, &["linux-x64", "macos-arm64"]);
        let signature = key.sign(
            if tamper { b"other" } else { &body },
            trusted.unwrap_or(&format!("patterm {version}")),
        );
        let mut files = files.lock().expect("files");
        let mut bases = vec![format!("https://releases.test/download/v{version}")];
        if latest {
            bases.push("https://releases.test/latest/download".into());
        }
        for base in bases {
            files.insert(format!("{base}/manifest.json"), body.clone());
            files.insert(
                format!("{base}/manifest.json.minisig"),
                signature.clone().into_bytes(),
            );
        }
    };

    let data = tempfile::tempdir().expect("data directory");
    let config = ServerConfig {
        data_dir: data.path().to_path_buf(),
        port: PORT,
        public_origin: ORIGIN.to_owned(),
        owner_login: None,
        renderer_dir: data.path().join("renderer"),
        listen: vec![[127, 0, 0, 1].into()],
        host_binary: data.path().join("patterm-host"),
        mcp_binary: data.path().join("patterm-mcp"),
        history_home: patterm_server::history::HistoryHome::Isolated(data.path().join("home")),
        origin_from_env: false,
        supervised: false,
        app_root: data.path().join("app"),
        browser_idle_retire: None,
        service_data_dir: false,
    };
    let access = ServerAccess::load(data.path()).expect("access");
    let service = Updates::with_urls(
        Some(install),
        false,
        data.path(),
        "https://releases.test/",
        "https://api.test/releases",
    );
    let overrides = AppOverrides {
        updates: Some(service),
        ..Default::default()
    };
    let app = TestApp(
        AppState::build(config, access, overrides)
            .await
            .expect("build"),
    );
    app.db.migrate().await.expect("migrate");
    {
        let http = {
            let (files, requests) = (Arc::clone(&files), Arc::clone(&requests));
            app.http.fake(move |request| {
                requests
                    .lock()
                    .expect("requests")
                    .push(request.url().to_owned());
                match files.lock().expect("files").get(request.url()) {
                    Some(body) => {
                        patterm_server::outbound_http::OutboundHttp::response().body(body.clone())
                    }
                    None => patterm_server::outbound_http::OutboundHttp::response()
                        .status(404)
                        .body("missing"),
                }
            })
        };
        let send = |method: &str, path: &str, body: Option<serde_json::Value>| {
            let request = match method {
                "GET" => app.get(path),
                "PUT" => app.put(path),
                _ => app.post(path),
            };
            let request = request.header("host", HOST).header("origin", ORIGIN);
            match body {
                Some(body) => request.json(body),
                None => request,
            }
        };
        let state: serde_json::Value = send("GET", "/api/settings/updates", None)
            .await
            .assert_ok()
            .json();
        assert_eq!(
            (
                &state["supported"],
                &state["currentVersion"],
                &state["status"],
                &state["settings"]
            ),
            (
                &json!(true),
                &json!("1.2.0"),
                &json!("idle"),
                &json!({ "autoCheck": true, "channel": "stable" })
            )
        );
        assert_eq!(
            state["restartDetail"],
            json!(
                "The server restarts to install the update. Agents and commands keep running, and browsers reconnect."
            )
        );

        // Nothing published yet: GitHub's 404 is an error, by path.
        let state: serde_json::Value = send("POST", "/api/updates/check", None)
            .await
            .assert_ok()
            .json();
        assert_eq!(
            (&state["status"], &state["error"]),
            (
                &json!("error"),
                &json!("Could not check for updates: /latest/download/manifest.json returned 404")
            )
        );

        publish("1.3.0", true, None, false);
        let state: serde_json::Value = send("POST", "/api/updates/check", None)
            .await
            .assert_ok()
            .json();
        assert_eq!(state["status"], json!("available"), "{state}");
        assert_eq!(
            state["latest"],
            json!({ "version": "1.3.0", "prerelease": false, "publishedAt": "2026-10-14T00:00:00Z", "notesUrl": "https://releases.test/tag/v1.3.0", "sha256": "a".repeat(64) })
        );
        assert_eq!(
            (
                &state["canApply"],
                &state["applyUnavailable"],
                &state["error"]
            ),
            (
                &json!(false),
                &json!(
                    "This server is not running as the patterm service. Update it with install.sh --update."
                ),
                &json!(null)
            )
        );
        let record = patterm_server::settings::read::<updates::UpdateRecord>(&app.db)
            .await
            .expect("record");
        assert_eq!(record.notified_versions, ["1.3.0"]);
        // Applying checks again, and refuses what this install can't run.
        send("POST", "/api/updates/apply", Some(json!({ "confirmed": true, "version": "1.3.0", "sha256": "a".repeat(64) })))
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "This server is not running as the patterm service. Update it with install.sh --update." }));
        send("POST", "/api/updates/apply", Some(json!({ "confirmed": true, "version": "1.2.9", "sha256": "a".repeat(64) })))
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "Patterm 1.3.0 is now the latest release. Review it, then update again." }));
        for (refused, field) in [
            (
                json!({ "confirmed": false, "version": "1.3.0", "sha256": "a".repeat(64) }),
                "confirmed",
            ),
            (
                json!({ "confirmed": true, "version": "", "sha256": "a".repeat(64) }),
                "version",
            ),
            (
                json!({ "confirmed": true, "sha256": "a".repeat(64) }),
                "version",
            ),
            (json!({ "confirmed": true, "version": "1.3.0" }), "sha256"),
            (
                json!({ "confirmed": true, "version": "1.3.0", "sha256": "A".repeat(64) }),
                "sha256",
            ),
        ] {
            let refused = send("POST", "/api/updates/apply", Some(refused)).await;
            refused.assert_status(422);
            assert!(
                refused.json()["errors"][field]
                    .as_array()
                    .is_some_and(|messages| !messages.is_empty()),
                "the validation error names {field}: {}",
                refused.json()
            );
        }

        // A tampered manifest, or one signed for another version.
        publish("1.3.1", true, None, true);
        let state: serde_json::Value = send("POST", "/api/updates/check", None)
            .await
            .assert_ok()
            .json();
        assert_eq!(
            (&state["status"], &state["error"], &state["latest"]),
            (
                &json!("error"),
                &json!("Could not check for updates: Signature verification failed"),
                &json!(null)
            )
        );
        publish("1.3.1", true, Some("patterm 1.3.0"), false);
        let state: serde_json::Value = send("POST", "/api/updates/check", None)
            .await
            .assert_ok()
            .json();
        assert_eq!(
            state["error"],
            json!("Could not check for updates: The release signature names a different version")
        );
        // The stable channel skips a prerelease marked latest.
        publish("1.4.0-rc.1", true, None, false);
        let state: serde_json::Value = send("POST", "/api/updates/check", None)
            .await
            .assert_ok()
            .json();
        assert_eq!(state["status"], json!("up_to_date"));

        // Settings: fields left out keep their value; null and unknown
        // fields are refused. A changed channel makes the last result stale.
        for refused in [
            json!({ "channel": null }),
            json!({ "autoCheck": null }),
            json!({ "extra": 1 }),
            json!({ "channel": "nightly" }),
        ] {
            send("PUT", "/api/settings/updates", Some(refused))
                .await
                .assert_status(422);
        }
        let state: serde_json::Value = send(
            "PUT",
            "/api/settings/updates",
            Some(json!({ "autoCheck": false })),
        )
        .await
        .assert_ok()
        .json();
        assert_eq!(
            (&state["settings"], &state["status"]),
            (
                &json!({ "autoCheck": false, "channel": "stable" }),
                &json!("up_to_date")
            )
        );
        let state: serde_json::Value = send(
            "PUT",
            "/api/settings/updates",
            Some(json!({ "channel": "prerelease" })),
        )
        .await
        .assert_ok()
        .json();
        assert_eq!(
            (&state["settings"], &state["status"]),
            (
                &json!({ "autoCheck": false, "channel": "prerelease" }),
                &json!("idle")
            )
        );
        // Prereleases come from the release listing: drafts and other tags
        // don't count. GitHub allows 125,000 characters of notes each.
        let mut listing = vec![
            json!({ "tag_name": "v9.0.0", "draft": true }),
            json!({ "tag_name": "nightly" }),
            json!({ "tag_name": "v1.4.0-rc.1" }),
        ];
        listing.extend((0..7).map(|n| json!({ "tag_name": format!("v1.3.{n}") })));
        for release in &mut listing {
            release["body"] = json!("n".repeat(125_000));
        }
        files.lock().expect("files").insert(
            "https://api.test/releases?per_page=10".into(),
            json!(listing).to_string().into_bytes(),
        );
        let state: serde_json::Value = send("POST", "/api/updates/check", None)
            .await
            .assert_ok()
            .json();
        assert_eq!(
            (
                &state["status"],
                &state["latest"]["version"],
                &state["latest"]["prerelease"]
            ),
            (&json!("available"), &json!("1.4.0-rc.1"), &json!(true))
        );
        let record = patterm_server::settings::read::<updates::UpdateRecord>(&app.db)
            .await
            .expect("record");
        assert_eq!(record.notified_versions, ["1.3.0", "1.4.0-rc.1"]);
        let api = requests
            .lock()
            .expect("requests")
            .iter()
            .filter(|url| url.starts_with("https://api.test/"))
            .count();
        assert_eq!(api, 1);
        assert!(
            requests
                .lock()
                .expect("requests")
                .iter()
                .all(|url| url.starts_with("https://releases.test/")
                    || url.starts_with("https://api.test/"))
        );

        // A source build never reaches the network.
        let before = requests.lock().expect("requests").len();
        let source = Updates::with_urls(
            None,
            false,
            data.path(),
            "https://releases.test",
            "https://api.test/releases",
        );
        let state = source.check(&app.0).await.expect("state");
        assert_eq!(
            (state.supported, state.apply_unavailable.as_deref()),
            (
                false,
                Some("This copy of Patterm was built from source, so it updates with git.")
            )
        );
        assert_eq!(requests.lock().expect("requests").len(), before);

        // A Rust release with the installer and verifier may update itself,
        // but only for the exact package digest the owner confirmed.
        std::fs::write(
            root.join("scripts/install-release.sh"),
            "#!/bin/sh\nexit 1\n",
        )
        .expect("installer");
        std::fs::create_dir_all(root.join("target/release")).expect("target");
        std::fs::write(root.join("target/release/patterm-server"), "").expect("server");
        let service = Updates::with_urls(
            updates::detect_for(&root, "linux", "x64"),
            true,
            data.path(),
            "https://releases.test",
            "https://api.test/releases",
        );
        let state = service.state(&app.db).await.expect("state");
        assert_eq!(
            (
                state.supported,
                state.can_apply,
                state.apply_unavailable.as_deref()
            ),
            (true, false, None)
        );
        assert_eq!(
            service
                .apply(&app.0, "1.4.0-rc.1", &"b".repeat(64))
                .await
                .map(drop)
                .map_err(|error| error.to_string()),
            Err(
                "The Patterm 1.4.0-rc.1 package has changed. Review it, then update again."
                    .to_owned()
            )
        );
        drop(http);
    }
}

#[tokio::test]
async fn directories_list_a_server_folder() {
    let server = server(None).await;
    let app = &server.app;
    let folders = tempfile::tempdir().expect("folders");
    let root = folders.path().to_str().expect("UTF-8").to_owned();
    for name in ["v10", "v2", "Beta", "site/.git", ".hidden"] {
        std::fs::create_dir_all(format!("{root}/{name}")).expect("folder");
    }
    std::fs::write(format!("{root}/file"), "").expect("file");
    let list = |query: &str| {
        app.get(format!("/api/directories?path={root}{query}"))
            .header("host", HOST)
    };

    let listing: serde_json::Value = list("").await.assert_ok().json();
    assert_eq!(listing["path"], root.as_str());
    assert_eq!(
        listing["parent"],
        folders
            .path()
            .parent()
            .and_then(|parent| parent.to_str())
            .expect("parent")
    );
    assert_eq!(listing["truncated"], false);
    assert_eq!(
        listing["entries"],
        json!([
            { "name": "Beta", "path": format!("{root}/Beta"), "git": false },
            { "name": "site", "path": format!("{root}/site"), "git": true },
            { "name": "v2", "path": format!("{root}/v2"), "git": false },
            { "name": "v10", "path": format!("{root}/v10"), "git": false }
        ])
    );
    let hidden: serde_json::Value = list("&showHidden=true&filter=H").await.assert_ok().json();
    assert_eq!(hidden["entries"][0]["name"], ".hidden");
    assert_eq!(hidden["entries"].as_array().map(Vec::len), Some(1));
    list("/missing")
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "message": format!("path does not exist: {root}/missing") }));
    list("&showHidden=maybe").await.assert_status(422);
}

#[tokio::test]
async fn requests_past_the_bounds_are_refused() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let server = server_with(port, None, None).await;
    let router = server.app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    let head = |method: &str, path: &str, length: usize| {
        format!(
            "{method} {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\norigin: http://127.0.0.1:{port}\r\ncontent-type: application/json\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n"
        )
    };
    let status = |request: String| async move {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        stream.write_all(request.as_bytes()).await.expect("write");
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).await.expect("read");
        String::from_utf8_lossy(&reply)
            .split(' ')
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .expect("status")
    };

    // Each holds an API place while the server waits for the rest of its body.
    let mut held = Vec::new();
    for _ in 0..32 {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        stream
            .write_all(format!("{}{{", head("POST", "/api/projects", 100)).as_bytes())
            .await
            .expect("write");
        held.push(stream);
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(status(head("GET", "/api/projects", 0)).await, 503);
    // Other requests have places of their own.
    assert_eq!(status(head("GET", "/health", 0)).await, 200);

    // A client that leaves gives its place back.
    held.pop();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(status(head("GET", "/api/projects", 0)).await, 200);
}

/// Shared MCP SQL fixture for contract tests.
fn mcp_fixture(root: &str) -> String {
    format!(
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_alpha', 'Alpha', '{root}/alpha', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
           ('project_beta', 'Beta', '{root}/beta', '2026-12-01T00:00:01.000Z', '2026-12-01T00:00:01.000Z', 'workspace');
         insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, created_at, updated_at) values
           ('process_10', 'project_alpha', null, 'agent', 'Orchestrator', 'running', '{root}/alpha', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z'),
           ('process_11', 'project_alpha', 'process_10', 'agent', 'Child', 'running', '{root}/alpha', '2026-12-01T01:00:01.000Z', '2026-12-01T01:00:01.000Z'),
           ('process_12', 'project_alpha', null, 'command', 'shell', 'running', '{root}/alpha', '2026-12-01T01:00:02.000Z', '2026-12-01T01:00:02.000Z'),
           ('process_13', 'project_beta', null, 'agent', 'Beta agent', 'running', '{root}/beta', '2026-12-01T01:00:03.000Z', '2026-12-01T01:00:03.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, started_at, cwd, mcp_identity, display_name) values
           ('session_orch', 'project_alpha', 'process_10', 'codex', 'orchestrator', '2026-12-01T01:00:00.000Z', '{root}/alpha', 'identity-orch', 'Orchestrator'),
           ('session_child', 'project_alpha', 'process_11', 'claude', 'child', '2026-12-01T01:00:01.000Z', '{root}/alpha', 'identity-child', 'Child'),
           ('session_beta', 'project_beta', 'process_13', 'opencode', 'orchestrator', '2026-12-01T01:00:03.000Z', '{root}/beta', 'identity-beta', 'Beta agent');"
    )
}

/// Auto-summary history: unambiguously identifies the native conversation,
/// seeds and invalidates the rolling cursor, builds a bounded runner context,
/// and recovers a stale thread by rebuild. Synthetic history and app rows only.
#[tokio::test]
async fn auto_summary_history_round_trip() {
    use patterm_harness::auto_summary::SummaryContext;
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, Coverage, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('summary_project', 'Summary', '/tmp/summary', 'now', 'now', 'workspace')",
    )
    .await
    .expect("project");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(&database, patterm_history::Options::default())
        .await
        .expect("history");
    let rows = [
        ("user", "Synthetic user text"),
        ("assistant", "Synthetic assistant text"),
    ];
    seed_summary_history(
        &history,
        "summary-conversation",
        "summary-session",
        Some("native-summary"),
        &rows,
    )
    .await;
    publish_summary_prose(
        &database,
        "summary-conversation",
        &[("User", rows[0].1), ("Assistant", rows[1].1)],
    )
    .await;
    let large = format!("{}abc", "🙂".repeat(10_000));
    seed_summary_history(
        &history,
        "large-conversation",
        "large-session",
        Some("native-large"),
        &[("user", large.as_str())],
    )
    .await;
    publish_summary_prose(&database, "large-conversation", &[("User", &large)]).await;
    let append_rows = [("user", "First append message")];
    seed_summary_history(
        &history,
        "revalidate-conversation",
        "revalidate-session",
        Some("native-revalidate"),
        &append_rows,
    )
    .await;
    publish_summary_prose(
        &database,
        "revalidate-conversation",
        &[("User", append_rows[0].1)],
    )
    .await;

    {
        let summary = AutoSummaryHistory::new(&history);
        let identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "summary-session",
            resume_id: Some("native-summary"),
        };
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let thread = snapshot
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("one conversation");
        let source = thread.source().clone();
        let state = thread.state().clone();
        assert_eq!(source.conversation_id, "summary-conversation");
        assert_eq!(source.native_id, "native-summary");
        assert_eq!(source.message_count, 2);
        assert_eq!(
            (state.position, state.byte_offset, state.revision),
            (0, 0, 0)
        );
        assert_eq!(state.origin, "beginning");
        assert!(!state.stale && !state.paused);
        assert_eq!(Coverage::of(&source, &state), Coverage::CatchingUp);

        let batch = summary
            .prepare(&app.db, &identity, SummaryContext::default(), &no_mask())
            .await
            .expect("batch")
            .expect("new prose");
        assert_eq!(
            batch.text(),
            "User: Synthetic user text\n\nAssistant: Synthetic assistant text"
        );
        assert_eq!(batch.cursor().position, 2);
        assert_eq!(
            batch.context().owner_goal.as_deref(),
            Some("Synthetic user text")
        );
        assert_eq!(
            batch
                .context()
                .memory
                .as_ref()
                .map(|memory| memory.goal.as_str()),
            Some("")
        );
        assert_eq!(batch.coverage(), Coverage::Complete);
        // Seed the consumed cursor for the reader's stale and rebuild cases.
        // The admission contracts exercise the guarded writer itself.
        drop(snapshot);
        sqlx::query(
            "update auto_summary_memory set position = ?, byte_offset = ?, prefix_hash = ?,
              message_hash = ?, revision = 1, updated_at = '2024-01-01T00:00:01Z'
             where project_id = 'summary_project' and provider = 'claude'
               and native_id = 'native-summary'",
        )
        .bind(batch.cursor().position)
        .bind(batch.cursor().byte_offset)
        .bind(&batch.cursor().prefix_hash)
        .bind(&batch.cursor().message_hash)
        .execute(app.db.write())
        .await
        .expect("consumed cursor");

        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let saved_thread = snapshot
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("current snapshot");
        let saved = saved_thread.state().clone();
        assert_eq!((saved.position, saved.revision), (2, 1));
        assert!(saved.updated_at.is_some());
        assert_eq!(Coverage::of(&source, &saved), Coverage::Complete);

        // A changed hash under the consumed prefix invalidates the cursor.
        change_summary_prefix(&database, "summary-conversation", 1, "changed").await;
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        assert!(
            snapshot
                .load(&app.db, &identity)
                .await
                .expect("load")
                .is_none()
        );
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let stale_thread = snapshot
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("stale snapshot");
        let stale = stale_thread.state().clone();
        assert!(stale.stale);
        assert_eq!((stale.position, stale.revision), (2, 2));
        assert_eq!(Coverage::of(&source, &stale), Coverage::Stale);
        assert!(
            summary
                .prepare(&app.db, &identity, SummaryContext::default(), &no_mask())
                .await
                .expect("batch")
                .is_none()
        );

        summary.rebuild(&app.db, &identity).await.expect("rebuild");
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let rebuilt_thread = snapshot
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("current snapshot");
        let rebuilt = rebuilt_thread.state().clone();
        assert!(!rebuilt.stale);
        assert_eq!(
            (rebuilt.position, rebuilt.byte_offset, rebuilt.revision),
            (0, 0, 3)
        );
        assert_eq!(rebuilt.origin, "beginning");
        assert_eq!(Coverage::of(&source, &rebuilt), Coverage::CatchingUp);

        summary.cancel(&app.db, &identity).await.expect("pause");
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let paused_thread = snapshot
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("current snapshot");
        let paused = paused_thread.state().clone();
        assert!(paused.paused);
        assert_eq!(Coverage::of(&source, &paused), Coverage::Paused);
        summary.resume(&app.db, &identity).await.expect("resume");
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        assert!(
            !snapshot
                .load(&app.db, &identity)
                .await
                .expect("load")
                .expect("current snapshot")
                .state()
                .paused
        );

        // A large pre-existing thread starts from a bounded recent tail and
        // keeps its partial origin visible through later coverage.
        let large_identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "large-session",
            resume_id: Some("native-large"),
        };
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let large_thread = snapshot
            .load(&app.db, &large_identity)
            .await
            .expect("load")
            .expect("large conversation");
        let large_source = large_thread.source().clone();
        let large_state = large_thread.state().clone();
        assert_eq!(large_state.origin, "partial");
        assert!(large_state.byte_offset > 0);
        assert_eq!(
            Coverage::of(&large_source, &large_state),
            Coverage::CatchingUp
        );
        let page = summary
            .prepare(
                &app.db,
                &large_identity,
                SummaryContext::default(),
                &no_mask(),
            )
            .await
            .expect("batch")
            .expect("tail prose");
        assert_eq!(page.cursor().position, large_source.message_count);
        assert_eq!(page.coverage(), Coverage::Partial);
        assert!(page.text().starts_with("User (continued): "));

        // A provider result revalidates against a fresh snapshot. An import
        // that only appended keeps the paid prefix valid.
        let revalidate_identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "revalidate-session",
            resume_id: Some("native-revalidate"),
        };
        let revalidate_batch = summary
            .prepare(
                &app.db,
                &revalidate_identity,
                SummaryContext::default(),
                &no_mask(),
            )
            .await
            .expect("batch")
            .expect("first prose");
        assert_eq!(revalidate_batch.coverage(), Coverage::Complete);
        append_summary_prose(
            &history,
            &database,
            "revalidate-conversation",
            1,
            "User",
            "Second append message",
        )
        .await;
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let (current, coverage) = snapshot
            .revalidate(&revalidate_identity, &revalidate_batch)
            .await
            .expect("revalidate")
            .expect("append keeps the prefix");
        assert_eq!(current.message_count, 2);
        assert_eq!(coverage, Coverage::CatchingUp);
        drop(snapshot);
        change_summary_prefix(&database, "revalidate-conversation", 0, "changed").await;
        assert!(
            summary
                .snapshot()
                .await
                .expect("snapshot")
                .revalidate(&revalidate_identity, &revalidate_batch)
                .await
                .expect("revalidate")
                .is_none()
        );
    }
}

fn summary_hash(text: &str) -> String {
    use sha2::{Digest as _, Sha256};
    hex::encode(Sha256::digest(text.as_bytes()))
}

async fn seed_summary_history(
    history: &patterm_history::History,
    id: &str,
    session: &str,
    native: Option<&str>,
    messages: &[(&str, &str)],
) {
    history
        .writer()
        .upsert_conversation(&patterm_history::NewConversation {
            id: id.to_owned(),
            provider: "claude".into(),
            provider_conversation_id: native.map(str::to_owned),
            project_id: Some("summary_project".into()),
            session_id: Some(session.into()),
            process_id: None,
            worktree_id: None,
            source_file_id: None,
            title: None,
            cwd: None,
            provider_version: None,
            started_at: None,
            updated_at: None,
            ended_at: None,
            status: "active".into(),
            link_confidence: None,
            link_reason: None,
            metadata: "{}".into(),
            created_at: "2024-01-01T00:00:00Z".into(),
            imported_at: "2024-01-01T00:00:00Z".into(),
        })
        .await
        .expect("conversation");
    let rows: Vec<patterm_history::NewMessage> = messages
        .iter()
        .enumerate()
        .map(|(seq, (role, text))| patterm_history::NewMessage {
            id: format!("{id}-{seq}"),
            seq: seq as i64,
            role: (*role).into(),
            kind: "message".into(),
            text: (*text).into(),
            metadata: "{}".into(),
            created_at: "2024-01-01T00:00:00Z".into(),
            ..patterm_history::NewMessage::default()
        })
        .collect();
    history
        .writer()
        .replace_messages(id, &rows)
        .await
        .expect("messages");
}

async fn publish_summary_prose(
    database: &std::path::Path,
    conversation_id: &str,
    rows: &[(&str, &str)],
) {
    use sqlx::Connection as _;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(database))
            .await
            .expect("history connection");
    let mut prefix = String::new();
    let mut bytes = 0;
    for (position, (label, text)) in rows.iter().enumerate() {
        let message_hash = summary_hash(&format!("{label}\n{text}"));
        prefix = summary_hash(&format!("{prefix}\n{message_hash}"));
        bytes += text.len() as i64;
        sqlx::query("insert into summary_prose values (?, ?, ?, ?, ?, ?, ?)")
            .bind(conversation_id)
            .bind(position as i64)
            .bind(format!("{conversation_id}-{position}"))
            .bind(*label)
            .bind(text.len() as i64)
            .bind(&message_hash)
            .bind(&prefix)
            .execute(&mut connection)
            .await
            .expect("prose row");
    }
    sqlx::query("insert into summary_prose_sources values (?, 1, ?, ?, ?)")
        .bind(conversation_id)
        .bind(rows.len() as i64)
        .bind(bytes)
        .bind(&prefix)
        .execute(&mut connection)
        .await
        .expect("prose source");
}

async fn append_summary_prose(
    history: &patterm_history::History,
    database: &std::path::Path,
    conversation_id: &str,
    position: i64,
    label: &str,
    text: &str,
) {
    history
        .writer()
        .append_messages(
            conversation_id,
            &[patterm_history::NewMessage {
                id: format!("{conversation_id}-{position}"),
                seq: position,
                role: if label == "User" { "user" } else { "assistant" }.into(),
                kind: "message".into(),
                text: text.into(),
                metadata: "{}".into(),
                created_at: "2024-01-01T00:00:00Z".into(),
                ..patterm_history::NewMessage::default()
            }],
        )
        .await
        .expect("appended message");

    use sqlx::Connection as _;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(database))
            .await
            .expect("history connection");
    let previous: String = sqlx::query_scalar(
        "select content_hash from summary_prose_sources where conversation_id = ?",
    )
    .bind(conversation_id)
    .fetch_one(&mut connection)
    .await
    .expect("source prefix");
    let message_hash = summary_hash(&format!("{label}\n{text}"));
    let prefix = summary_hash(&format!("{previous}\n{message_hash}"));
    sqlx::query("insert into summary_prose values (?, ?, ?, ?, ?, ?, ?)")
        .bind(conversation_id)
        .bind(position)
        .bind(format!("{conversation_id}-{position}"))
        .bind(label)
        .bind(text.len() as i64)
        .bind(&message_hash)
        .bind(&prefix)
        .execute(&mut connection)
        .await
        .expect("appended prose");
    sqlx::query(
        "update summary_prose_sources set revision = revision + 1,
          message_count = message_count + 1, total_bytes = total_bytes + ?, content_hash = ?
         where conversation_id = ?",
    )
    .bind(text.len() as i64)
    .bind(&prefix)
    .bind(conversation_id)
    .execute(&mut connection)
    .await
    .expect("appended source");
}

async fn change_summary_prefix(
    database: &std::path::Path,
    conversation_id: &str,
    position: i64,
    prefix: &str,
) {
    use sqlx::Connection as _;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(database))
            .await
            .expect("history connection");
    sqlx::query(
        "update summary_prose set prefix_hash = ? where conversation_id = ? and position = ?",
    )
    .bind(prefix)
    .bind(conversation_id)
    .bind(position)
    .execute(&mut connection)
    .await
    .expect("changed prefix");
}

/// A rebuild of an empty projection must not leave a zero cap that blocks the
/// text imported afterwards, and a carried zero must read as no cap.
#[tokio::test]
async fn auto_summary_history_zero_rebuild_target_stays_buildable() {
    use patterm_harness::auto_summary::SummaryContext;
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('summary_project', 'Summary', '/tmp/summary-zero', 'now', 'now', 'workspace')",
    )
    .await
    .expect("project");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(&database, patterm_history::Options::default())
        .await
        .expect("history");
    seed_summary_history(
        &history,
        "empty-conversation",
        "empty-session",
        Some("native-empty"),
        &[],
    )
    .await;
    publish_summary_prose(&database, "empty-conversation", &[]).await;

    {
        let summary = AutoSummaryHistory::new(&history);
        let identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "empty-session",
            resume_id: Some("native-empty"),
        };
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let thread = snapshot
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("empty conversation");
        assert_eq!(thread.source().message_count, 0);
        drop(snapshot);
        summary.rebuild(&app.db, &identity).await.expect("rebuild");

        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let rebuilt = snapshot
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("rebuilt conversation");
        assert_eq!(rebuilt.state().rebuild_end, None);

        append_summary_prose(
            &history,
            &database,
            "empty-conversation",
            0,
            "User",
            "First text after an empty rebuild",
        )
        .await;
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let thread = snapshot
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("appended conversation");
        assert_eq!(thread.source().message_count, 1);
        let batch = summary
            .prepare(&app.db, &identity, SummaryContext::default(), &no_mask())
            .await
            .expect("batch")
            .expect("appended prose is buildable");
        assert_eq!(batch.cursor().position, 1);
        assert_eq!(
            batch.coverage(),
            patterm_server::auto_summaries::history::Coverage::Complete
        );

        run_sql(
            &app.db,
            "update auto_summary_memory set rebuild_end = 0
             where project_id = 'summary_project' and provider = 'claude'
               and native_id = 'native-empty'",
        )
        .await
        .expect("carried zero");
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let thread = snapshot
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("carried zero conversation");
        assert_eq!(thread.state().rebuild_end, Some(0));
        assert!(
            summary
                .prepare(&app.db, &identity, SummaryContext::default(), &no_mask())
                .await
                .expect("batch")
                .is_some()
        );
    }
}

/// Prepare always resolves and reads on one fresh WAL snapshot. A snapshot
/// held across a cross-project relink cannot feed its old thread to a later
/// build, and the old project no longer resolves prose before submission.
#[tokio::test]
async fn auto_summary_prepare_ignores_a_relinked_project_snapshot() {
    use patterm_harness::auto_summary::SummaryContext;
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('summary_project', 'Old', '/tmp/summary-old', 'now', 'now', 'workspace'),
           ('summary_project_b', 'New', '/tmp/summary-new', 'now', 'now', 'workspace')",
    )
    .await
    .expect("projects");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(&database, patterm_history::Options::default())
        .await
        .expect("history");
    seed_summary_history(
        &history,
        "relink-conversation",
        "relink-session",
        Some("native-relink"),
        &[("user", "Old project prose")],
    )
    .await;
    publish_summary_prose(
        &database,
        "relink-conversation",
        &[("User", "Old project prose")],
    )
    .await;

    {
        let summary = AutoSummaryHistory::new(&history);
        let old = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "relink-session",
            resume_id: Some("native-relink"),
        };
        let new = SummaryIdentity {
            project_id: "summary_project_b",
            ..old
        };

        let old_batch = summary
            .prepare(&app.db, &old, SummaryContext::default(), &no_mask())
            .await
            .expect("prepare")
            .expect("old prose");
        assert_eq!(old_batch.text(), "User: Old project prose");

        // Two WAL snapshots overlap: A keeps the old project's prose, while a
        // second writer relinks the conversation and replaces its message.
        let mut a = summary.snapshot().await.expect("snapshot");
        assert!(a.load(&app.db, &old).await.expect("load").is_some());
        let mut history_a = history
            .reader()
            .summary_snapshot()
            .await
            .expect("history snapshot");
        assert!(history_a.source(&old).await.expect("source").is_some());

        replace_and_relink_summary(
            &history,
            &database,
            "relink-conversation",
            "summary_project_b",
            "User",
            "New project prose",
        )
        .await;

        // A still sees the old snapshot. The fresh combined prepare sees the
        // relinked conversation and its distinct prose, never A's old thread.
        assert!(history_a.source(&old).await.expect("source").is_some());
        assert_eq!(
            history_a
                .first_user_text("relink-conversation", &no_mask())
                .await
                .expect("first user")
                .as_deref(),
            Some("Old project prose")
        );
        assert!(a.load(&app.db, &old).await.expect("load").is_some());
        assert!(
            summary
                .prepare(&app.db, &old, SummaryContext::default(), &no_mask())
                .await
                .expect("prepare")
                .is_none()
        );
        let batch = summary
            .prepare(&app.db, &new, SummaryContext::default(), &no_mask())
            .await
            .expect("prepare")
            .expect("relinked prose");
        assert_eq!(batch.text(), "User: New project prose");
        assert_eq!(
            batch.context().owner_goal.as_deref(),
            Some("New project prose")
        );
        assert_eq!(
            batch.coverage(),
            patterm_server::auto_summaries::history::Coverage::Complete
        );
        drop(a);

        // A batch prepared for the old identity cannot be revalidated as the
        // new one, even though the conversation row itself is the same.
        let mut fresh = summary.snapshot().await.expect("snapshot");
        assert!(
            fresh
                .revalidate(&new, &old_batch)
                .await
                .expect("revalidate")
                .is_none()
        );
    }
}

/// Final redaction runs after shaping. A known value split by BEL joins when
/// controls are removed, so prose, owner goal, caller fields and carried
/// memory must be masked again at the boundary.
#[tokio::test]
async fn auto_summary_prepare_redacts_after_shaping() {
    use patterm_harness::auto_summary::{SummaryContext, SummaryMemory, SummaryResult};
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('summary_project', 'Summary', '/tmp/summary-redact', 'now', 'now', 'workspace')",
    )
    .await
    .expect("project");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(&database, patterm_history::Options::default())
        .await
        .expect("history");
    seed_summary_history(
        &history,
        "redaction-conversation",
        "redaction-session",
        Some("native-redaction"),
        &[("user", "Goal synthetic-\u{7}secret tail")],
    )
    .await;
    // The stored projection is already shaped once: the BEL is gone and the
    // known value is joined, but it predates the final known-value boundary.
    publish_summary_prose(
        &database,
        "redaction-conversation",
        &[("User", "Goal synthetic-secret tail")],
    )
    .await;

    let recap = serde_json::json!({
        "goal": "synthetic-\u{7}secret goal",
        "decisions": "synthetic-\u{7}secret decisions",
        "completed": "synthetic-\u{7}secret completed",
        "unresolved": "synthetic-\u{7}secret unresolved",
    })
    .to_string();
    run_sql(
        &app.db,
        &format!(
            "insert into auto_summary_memory
               (project_id, provider, native_id, position, byte_offset, prefix_hash,
                message_hash, recap, origin, stale, paused, revision)
             values ('summary_project', 'claude', 'native-redaction', 0, 0, '', '', '{recap}',
                'beginning', 0, 0, 0)"
        ),
    )
    .await
    .expect("carried memory");

    {
        let summary = AutoSummaryHistory::new(&history);
        let identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "redaction-session",
            resume_id: Some("native-redaction"),
        };
        let prefix = format!("{}-", "sk");
        let raw_pattern = format!("{prefix}\u{7}FixtureVaultSegmentSyntheticRemainderXYZ");
        let secret_mask = SummaryMask::new(&["synthetic-secret".into()]);
        let pattern_mask = SummaryMask::new(&["FixtureVaultSegment".into()]);
        let context = SummaryContext {
            thread_name: Some(Some("Thread synthetic-\u{7}secret name".into())),
            previous_summary: Some(Some("Recap synthetic-\u{7}secret".into())),
            previous_title: Some(Some("Title synthetic-\u{7}secret".into())),
            native_title: Some(Some("Native synthetic-\u{7}secret".into())),
            references: Some(vec!["ref synthetic-\u{7}secret".into()]),
            todos: Some(vec!["todo synthetic-\u{7}secret".into()]),
            ..SummaryContext::default()
        };
        let batch = summary
            .prepare(&app.db, &identity, context, &secret_mask)
            .await
            .expect("prepare")
            .expect("prepared prose");
        let context = batch.context();
        for text in [
            batch.text(),
            context.owner_goal.as_deref().unwrap_or_default(),
            context
                .thread_name
                .as_ref()
                .and_then(|value| value.as_deref())
                .unwrap_or_default(),
            context
                .previous_summary
                .as_ref()
                .and_then(|value| value.as_deref())
                .unwrap_or_default(),
            context
                .previous_title
                .as_ref()
                .and_then(|value| value.as_deref())
                .unwrap_or_default(),
            context
                .native_title
                .as_ref()
                .and_then(|value| value.as_deref())
                .unwrap_or_default(),
            context
                .references
                .as_ref()
                .and_then(|values| values.first())
                .map(String::as_str)
                .unwrap_or_default(),
            context
                .todos
                .as_ref()
                .and_then(|values| values.first())
                .map(String::as_str)
                .unwrap_or_default(),
        ] {
            assert!(!text.contains("synthetic-secret"), "{text}");
            assert!(text.contains("[REDACTED]"), "{text}");
        }
        let memory = context.memory.as_ref().expect("memory");
        for text in [
            &memory.goal,
            &memory.decisions,
            &memory.completed,
            &memory.unresolved,
        ] {
            assert!(!text.contains("synthetic-secret"), "{text}");
            assert!(text.contains("[REDACTED]"), "{text}");
        }

        let mut result = SummaryResult {
            summary: "synthetic-\u{7}secret summary".into(),
            title: Some("synthetic-\u{7}secret title".into()),
            status: Some("synthetic-\u{7}secret status".into()),
            memory: Some(SummaryMemory {
                goal: "synthetic-\u{7}secret goal".into(),
                decisions: "synthetic-\u{7}secret decisions".into(),
                completed: "synthetic-\u{7}secret completed".into(),
                unresolved: "synthetic-\u{7}secret unresolved".into(),
            }),
        };
        summary
            .shape_result(&mut result, &secret_mask)
            .expect("shape result");
        for text in [
            result.summary.as_str(),
            result.title.as_deref().unwrap_or_default(),
            result.status.as_deref().unwrap_or_default(),
            result
                .memory
                .as_ref()
                .map(|memory| memory.goal.as_str())
                .unwrap_or_default(),
        ] {
            assert!(!text.contains("synthetic-secret"), "{text}");
            assert!(text.contains("[REDACTED]"), "{text}");
        }

        let mut patterned = SummaryResult {
            summary: raw_pattern.clone(),
            title: Some(raw_pattern.clone()),
            status: Some(raw_pattern.clone()),
            memory: Some(SummaryMemory {
                goal: raw_pattern.clone(),
                decisions: raw_pattern.clone(),
                completed: raw_pattern.clone(),
                unresolved: raw_pattern.clone(),
            }),
        };
        summary
            .shape_result(&mut patterned, &pattern_mask)
            .expect("shape pattern result");
        for text in [
            patterned.summary.as_str(),
            patterned.title.as_deref().unwrap_or_default(),
            patterned.status.as_deref().unwrap_or_default(),
            patterned
                .memory
                .as_ref()
                .map(|memory| memory.goal.as_str())
                .unwrap_or_default(),
        ] {
            assert!(!text.contains("FixtureVaultSegment"), "{text}");
            assert!(!text.contains("SyntheticRemainderXYZ"), "{text}");
        }

        let mut blank = SummaryResult {
            summary: "ok".into(),
            title: Some("\u{1b}[31m".into()),
            status: Some("\u{7}".into()),
            memory: None,
        };
        summary
            .shape_result(&mut blank, &secret_mask)
            .expect("shape blank optional fields");
        assert!(blank.title.is_none());
        assert!(blank.status.is_none());

        let mut empty = SummaryResult {
            summary: "\u{7}".into(),
            title: None,
            status: None,
            memory: None,
        };
        let error = summary
            .shape_result(&mut empty, &secret_mask)
            .expect_err("empty summary");
        assert_eq!(error.to_string(), "Summary result was empty.");

        // Malformed carried memory reports a fixed error.
        run_sql(
            &app.db,
            "update auto_summary_memory set recap = '\"synthetic-secret\"'
             where project_id = 'summary_project' and provider = 'claude'
               and native_id = 'native-redaction'",
        )
        .await
        .expect("malformed recap");
        let error = match summary
            .prepare(&app.db, &identity, SummaryContext::default(), &secret_mask)
            .await
        {
            Err(error) => error,
            Ok(_) => panic!("malformed memory prepared"),
        };
        assert_eq!(error.to_string(), "Stored summary memory is invalid.");
        assert!(!error.to_string().contains("synthetic-secret"));
        run_sql(
            &app.db,
            "update auto_summary_memory set recap = '{}'
             where project_id = 'summary_project' and provider = 'claude'
               and native_id = 'native-redaction'",
        )
        .await
        .expect("reset recap");
    }
}

/// A final label mask can grow a page that was exactly at the escaped limit.
/// The boundary must fail closed without advancing the stored cursor.
#[tokio::test]
async fn auto_summary_prepare_rejects_post_mask_label_overflow() {
    use patterm_harness::auto_summary::SummaryContext;
    use patterm_history::{SummaryCursor, SummarySource};
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('summary_project', 'Summary', '/tmp/summary-overflow', 'now', 'now', 'workspace')",
    )
    .await
    .expect("project");

    let text = "x".repeat(9_000);
    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(&database, patterm_history::Options::default())
        .await
        .expect("history");
    seed_summary_history(
        &history,
        "overflow-conversation",
        "overflow-session",
        Some("native-overflow"),
        &[("user", &text)],
    )
    .await;
    publish_summary_prose(&database, "overflow-conversation", &[("User", &text)]).await;

    let source = SummarySource {
        conversation_id: "overflow-conversation".into(),
        provider: "claude".into(),
        native_id: "native-overflow".into(),
        revision: 1,
        message_count: 1,
        total_bytes: text.len() as i64,
    };
    let mut snapshot = history.reader().summary_snapshot().await.expect("snapshot");
    let page = snapshot
        .page(
            &source,
            &SummaryCursor {
                position: 0,
                byte_offset: 0,
                prefix_hash: String::new(),
                message_hash: String::new(),
            },
            1,
            8192,
            &SummaryMask::new(&[]),
        )
        .await
        .expect("page")
        .expect("page text");
    assert_eq!(
        serde_json::to_string(&page.text).expect("json").len() - 2,
        8192
    );

    {
        let summary = AutoSummaryHistory::new(&history);
        let identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "overflow-session",
            resume_id: Some("native-overflow"),
        };
        let error = match summary
            .prepare(
                &app.db,
                &identity,
                SummaryContext::default(),
                &SummaryMask::new(&["User".into()]),
            )
            .await
        {
            Err(error) => error,
            Ok(_) => panic!("post-mask overflow prepared"),
        };
        assert_eq!(
            error.to_string(),
            "Summary text exceeded the limit after redaction."
        );

        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let thread = snapshot
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("thread");
        assert_eq!(thread.state().position, 0);
        assert_eq!(thread.state().byte_offset, 0);
        assert_eq!(thread.state().revision, 0);
    }
}

/// Native ingest must scan the original text before a cached literal can
/// split a credential pattern. Import synthetic Claude transcripts, publish
/// through the normal importer, then prepare and read the owner goal.
#[tokio::test]
async fn auto_summary_native_import_redaction_order() {
    use patterm_harness::auto_summary::SummaryContext;
    use patterm_history::{
        History, ImportInputs, ImportRequest, LinkContext, LinkProject, LinkSession, Provider,
        Source,
    };
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('summary_project', 'Summary', '/tmp/summary-native', 'now', 'now', 'workspace')",
    )
    .await
    .expect("project");

    let prefix = format!("{}-", "sk");
    let cached = "FixtureVaultSegment";
    let suffix = "SyntheticRemainderXYZ";
    let plain = "A plain goal with no credentials.";
    let historical_escape = format!("{prefix}\u{1b}[REDACTED]{suffix}");
    let adjacent = "\u{1b}[31m Authorization: Bearer QaRSuffix\u{1b}[0m".to_owned();
    let plain_control = format!("\u{1b}[31m {plain}\u{1b}[0m");
    let cases = [
        ("contiguous", format!("{prefix}{cached}{suffix}")),
        ("split", format!("{prefix}\u{7}{cached}{suffix}")),
        (
            "normal",
            format!("prefix {prefix}ABCDEFGHIJKLMNOPQRSTUVWXYZ123456 suffix"),
        ),
        ("historical", format!("{prefix}[REDACTED]{suffix}")),
        ("historical_escape", historical_escape.clone()),
        ("bearer", format!("Authorization: Bearer Qin{cached}Tail")),
        ("named", format!("apiKey = \"Qin{cached}Tail\"")),
        (
            "colour",
            format!("Authorization: Bearer QaR\u{1b}[31m{suffix}\u{1b}[0m"),
        ),
        ("adjacent", adjacent.clone()),
        (
            "mixed",
            format!(
                "plain {prefix}ABCDEFGHIJKLMNOPQRSTUVWXYZ123456 and {prefix}\u{7}{cached}{suffix}"
            ),
        ),
        (
            "osc_title",
            format!(
                "\u{1b}]0;Authorization: Bearer QaR{suffix}\u{7} Authorization: Bearer QaR\u{1b}[31m{suffix}\u{1b}[0m"
            ),
        ),
        (
            "osc_link",
            format!(
                "\u{1b}]8;;https://example.invalid/Authorization: Bearer QaR{suffix}\u{7} Authorization: Bearer QaR\u{1b}[31m{suffix}\u{1b}[0m"
            ),
        ),
        ("plain", plain.to_owned()),
        ("plain_control", plain_control.clone()),
    ];

    let root = tempfile::tempdir().expect("source root");
    let projects = root.path().join("claude/projects/-work");
    std::fs::create_dir_all(&projects).expect("project directory");
    for (name, text) in &cases {
        let row = json!({
            "type": "user",
            "uuid": format!("{name}-u1"),
            "timestamp": "2099-01-01T00:00:00.000Z",
            "sessionId": name,
            "message": {"role": "user", "content": [{"type": "text", "text": text}]},
        });
        std::fs::write(projects.join(format!("{name}.jsonl")), format!("{row}\n"))
            .expect("source transcript");
    }

    let history_db = root.path().join("history.db");
    let history = History::open(&history_db, patterm_history::Options::default())
        .await
        .expect("history");
    let inputs = ImportInputs {
        sources: vec![Source::for_path(
            Provider::Claude,
            root.path().join("claude").to_str().expect("root"),
            Some("source_native".into()),
        )],
        link: LinkContext {
            sessions: cases
                .iter()
                .map(|(name, _)| LinkSession {
                    id: format!("{name}-session"),
                    project_id: "summary_project".into(),
                    process_id: None,
                    worktree_id: None,
                    harness: Some("claude".into()),
                    resume_id: Some((*name).into()),
                    cwd: None,
                    started_at: "2099-01-01T00:00:00.000Z".into(),
                    exited_at: None,
                })
                .collect(),
            worktrees: Vec::new(),
            projects: vec![LinkProject {
                id: "summary_project".into(),
                path: root.path().to_string_lossy().into_owned(),
            }],
        },
        secrets: vec![cached.into()],
    };
    let outcome = history
        .ingest(&ImportRequest::default(), &inputs, &mut |_| {})
        .await
        .expect("native import");
    assert_eq!(outcome.totals.conversations_imported, 14);
    let again = history
        .ingest(&ImportRequest::default(), &inputs, &mut |_| {})
        .await
        .expect("repeat import");
    assert_eq!(again.totals.conversations_imported, 0);
    assert_eq!(again.totals.messages_imported, 0);

    // The normal row keeps ordinary surrounding prose and only its credential
    // token is replaced. Overlap rows are withheld whole.
    {
        use sqlx::Connection as _;
        use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
        let mut connection =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&history_db))
                .await
                .expect("history connection");
        let query = "select text from conversation_messages m join conversations c on c.id = m.conversation_id
                     where c.provider_conversation_id = ? limit 1";
        for name in [
            "normal",
            "contiguous",
            "split",
            "bearer",
            "named",
            "mixed",
            "historical",
            "historical_escape",
            "colour",
            "adjacent",
            "osc_title",
            "osc_link",
            "plain",
            "plain_control",
        ] {
            let text: String = sqlx::query_scalar(query)
                .bind(name)
                .fetch_one(&mut connection)
                .await
                .expect("stored text");
            match name {
                "normal" => {
                    assert!(text.starts_with("prefix "), "{text}");
                    assert!(text.ends_with(" suffix"), "{text}");
                    assert!(!text.contains("ABCDEFGHI"), "{text}");
                }
                "historical" => assert_eq!(text, format!("{prefix}[REDACTED]{suffix}")),
                "historical_escape" => assert_eq!(text, historical_escape),
                "colour" => assert_eq!(text, "[REDACTED]"),
                "adjacent" => {
                    assert_eq!(text, "\u{1b}[31m Authorization: Bearer [REDACTED]\u{1b}[0m");
                }
                "plain" => assert_eq!(text, plain),
                "plain_control" => assert_eq!(text, plain_control),
                _ => assert_eq!(text, "[REDACTED]"),
            }
        }
    }

    {
        let summary = AutoSummaryHistory::new(&history);
        let mask = SummaryMask::new(&[]);
        for (name, _) in &cases {
            let session_id = format!("{name}-session");
            let identity = SummaryIdentity {
                project_id: "summary_project",
                provider: "claude",
                session_id: &session_id,
                resume_id: Some(name),
            };
            let batch = summary
                .prepare(&app.db, &identity, SummaryContext::default(), &mask)
                .await
                .expect("prepare")
                .expect("prepared batch");
            let mut snapshot = summary.snapshot().await.expect("snapshot");
            let thread = snapshot
                .load(&app.db, &identity)
                .await
                .expect("load")
                .expect("thread");
            let conversation = thread.source().conversation_id.clone();
            drop(snapshot);
            let mut history_snapshot = history
                .reader()
                .summary_snapshot()
                .await
                .expect("history snapshot");
            let goal = history_snapshot
                .first_user_text(&conversation, &mask)
                .await
                .expect("owner goal");
            if *name == "plain" || *name == "plain_control" {
                assert!(batch.text().contains(plain), "{}", batch.text());
                assert_eq!(goal.as_deref(), Some(plain));
                continue;
            }
            assert!(!batch.text().contains(cached), "{}", batch.text());
            assert!(!batch.text().contains(suffix), "{}", batch.text());
            assert!(!batch.text().contains("Qin"), "{}", batch.text());
            assert!(!batch.text().contains("Tail"), "{}", batch.text());
            match *name {
                "normal" => assert_eq!(goal.as_deref(), Some("prefix [REDACTED] suffix")),
                "adjacent" => assert_eq!(goal.as_deref(), Some("Authorization: Bearer [REDACTED]")),
                _ => assert!(goal.is_none(), "{name}: {goal:?}"),
            }
        }
    }
}

/// A new database has no dictionary. One is trained as soon as there are
/// enough messages, within the first import, and later conversations use it,
/// even from one file, as OpenCode keeps them.
#[tokio::test]
async fn a_new_history_starts_compressing_during_its_first_import() {
    use patterm_history::{History, ImportInputs, ImportRequest, Options, Provider, Source};
    use sqlx::Connection as _;
    let root = tempfile::tempdir().expect("root");
    let source = root.path().join("opencode.db");
    let mut db = sqlx::SqliteConnection::connect(&format!("sqlite:{}?mode=rwc", source.display()))
        .await
        .expect("opencode.db");
    sqlx::raw_sql(
        "create table session_v2 (id text primary key, directory text, title text, version text,
           time_created integer, time_updated integer, parent_id text, agent text, model text,
           metadata text, time_archived integer);
         create table session_message (id text primary key, session_id text, type text, seq integer,
           time_created integer, time_updated integer, data text);
         insert into session_v2 (id, directory, title, version, time_created, time_updated, metadata)
           values ('a', '/work', 'Newer, so read first', '2', 2, 2, '{}'), ('b', '/work', 'Older', '2', 1, 1, '{}');
         with recursive at(n) as (select 0 union all select n + 1 from at where n < 6049)
         insert into session_message select 'm' || n, iif(n < 6000, 'a', 'b'), 'user', n, n, n,
           json_object('files', json_array(), 'time', json_object(), 'text',
             'Message ' || n || ': run the affected tests for module ' || (n * 7919) || ', then report what failed and why.')
           from at;",
    )
    .execute(&mut db)
    .await
    .expect("conversations");
    db.close().await.expect("close");

    let path = root.path().join("history.db");
    let history = History::open(&path, Options::default())
        .await
        .expect("history");
    let inputs = ImportInputs {
        sources: vec![Source::for_path(
            Provider::Opencode,
            source.to_str().expect("path"),
            None,
        )],
        ..ImportInputs::default()
    };
    history
        .ingest(&ImportRequest::default(), &inputs, &mut |_| {})
        .await
        .expect("import");
    let mut db = sqlx::SqliteConnection::connect(&format!("sqlite:{}", path.display()))
        .await
        .expect("history.db");
    let stored: Vec<(String, String, i64)> = sqlx::query_as(
        "select c.provider_conversation_id, typeof(m.text), count(*) from conversation_messages m
         join conversations c on c.id = m.conversation_id group by 1, 2 order by 1, 2",
    )
    .fetch_all(&mut db)
    .await
    .expect("stored");
    assert_eq!(
        stored,
        [
            ("a".to_owned(), "text".to_owned(), 6000),
            ("b".to_owned(), "blob".to_owned(), 50)
        ]
    );
}

async fn seed_summary_agent(
    db: &patterm_server::database::Database,
    process: &str,
    session: &str,
    resume: Option<&str>,
    status: &str,
    activity: &str,
    started_at: &str,
) {
    let resume = resume.map_or_else(|| "null".to_owned(), |value| format!("'{value}'"));
    run_sql(
        db,
        &format!(
            "insert into processes (id, project_id, parent_process_id, kind, name, status, activity, created_at, updated_at)
             values ('{process}', 'summary_project', null, 'agent', 'Agent', '{status}', '{activity}',
               '2024-01-01T00:00:00Z', '2024-01-01T00:00:00Z');
             insert into sessions (id, project_id, process_id, harness, session_role, resume_id, started_at)
             values ('{session}', 'summary_project', '{process}', 'claude', 'agent', {resume}, '{started_at}');
             insert into auto_summary_enrollments (process_id) values ('{process}')"
        ),
    )
    .await
    .expect("summary agent");
}

async fn store_summary_settings(
    db: &patterm_server::database::Database,
    value: &str,
    updated: &str,
) {
    sqlx::query(
        "insert into settings (key, value, updated_at) values ('auto_summaries.v1', ?, ?)
         on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(value)
    .bind(updated)
    .execute(db.write())
    .await
    .expect("summary settings");
}

async fn summary_memory(
    db: &patterm_server::database::Database,
    native: &str,
) -> (i64, String, i64) {
    sqlx::query_as(
        "select position, recap, revision from auto_summary_memory
         where project_id = 'summary_project' and provider = 'claude' and native_id = ?",
    )
    .bind(native)
    .fetch_one(db.read())
    .await
    .expect("summary memory")
}

#[allow(clippy::type_complexity)]
async fn summary_visible(
    db: &patterm_server::database::Database,
    process: &str,
    session: &str,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let process: (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "select auto_summary, auto_status, auto_summary_provider,
          auto_summary_coverage from processes where id = ?",
    )
    .bind(process)
    .fetch_one(db.read())
    .await
    .expect("summary process");
    let title: Option<String> = sqlx::query_scalar("select auto_title from sessions where id = ?")
        .bind(session)
        .fetch_one(db.read())
        .await
        .expect("summary title");
    (process.0, process.1, process.2, process.3, title)
}

async fn history_execute(database: &std::path::Path, sql: &str) {
    use sqlx::Connection as _;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(database))
            .await
            .expect("history connection");
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut connection)
        .await
        .expect("history SQL");
}

async fn refuse_summary_admission(
    queue: &patterm_server::history::ImportQueue,
    admission: patterm_server::auto_summaries::history::SummaryAdmission,
) {
    let outcome = queue
        .run_now(patterm_server::history::Action::AdmitSummary(admission))
        .await
        .expect("admission ran");
    assert_eq!(outcome["admitted"], serde_json::json!(false), "{outcome}");
}

/// Admission writes the cursor, recap and visible fields only from a fresh
/// history and APP check. An append keeps the paid prefix and advances the
/// internal recap without replacing the visible summary until coverage catches
/// up.
#[tokio::test]
async fn auto_summary_admission_advances_after_append_and_catches_up() {
    use patterm_harness::auto_summary::{SummaryContext, SummaryMemory, SummaryResult};
    use patterm_protocol::auto_summaries::AutoSummarySettings;
    use patterm_server::auto_summaries::history::{
        AutoSummaryHistory, SummaryAdmission, SummaryIdentity, SummaryTarget,
    };
    use patterm_server::history::{Action, ImportQueue};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('summary_project', 'Summary', '/tmp/summary-admission', 'now', 'now', 'workspace')",
    )
    .await
    .expect("project");
    seed_summary_agent(
        &app.db,
        "summary_agent",
        "summary_session",
        Some("native-admission"),
        "running",
        "idle",
        "2024-01-01T00:00:00Z",
    )
    .await;

    let settings = AutoSummarySettings {
        enabled: true,
        titles: true,
        ..AutoSummarySettings::default()
    };
    let settings_json = serde_json::to_string(&settings).expect("settings JSON");
    store_summary_settings(&app.db, &settings_json, "2024-01-01T00:00:00Z").await;
    let (settings, updated) = patterm_server::auto_summaries::settings_with_stamp(app)
        .await
        .expect("settings pair");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = Arc::new(
        patterm_history::History::open(&database, patterm_history::Options::default())
            .await
            .expect("history"),
    );
    seed_summary_history(
        &history,
        "admission-conversation",
        "summary_session",
        Some("native-admission"),
        &[("user", "Goal: ship the thing")],
    )
    .await;
    publish_summary_prose(
        &database,
        "admission-conversation",
        &[("User", "Goal: ship the thing")],
    )
    .await;

    let (queue, worker) = ImportQueue::start(
        app,
        history.clone(),
        Arc::new(|_: &patterm_server::history::Action, _: &serde_json::Value| {}),
    );

    let identity = SummaryIdentity {
        project_id: "summary_project",
        provider: "claude",
        session_id: "summary_session",
        resume_id: Some("native-admission"),
    };
    let target = SummaryTarget {
        process_id: "summary_agent",
        session_id: "summary_session",
        harness: "claude",
        resume_id: Some("native-admission"),
    };
    let result = |summary: &str, status: &str, title: &str, goal: &str| SummaryResult {
        title: Some(title.to_owned()),
        status: Some(status.to_owned()),
        summary: summary.to_owned(),
        memory: Some(SummaryMemory {
            goal: goal.to_owned(),
            decisions: "Use the history queue".to_owned(),
            completed: String::new(),
            unresolved: String::new(),
        }),
    };

    let batch = AutoSummaryHistory::new(&history)
        .prepare(
            &app.db,
            &identity,
            SummaryContext::default(),
            &SummaryMask::new(&[]),
        )
        .await
        .expect("prepare")
        .expect("batch");
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result(
            "The owner wants the thing shipped.",
            "Building the thing",
            "Ship the thing",
            "Ship the thing",
        ),
    )
    .expect("admission");
    let debug = format!("{admission:?}");
    assert!(!debug.contains("owner wants"), "{debug}");
    assert!(!debug.contains("Ship the thing"), "{debug}");
    assert!(!debug.contains("native-admission"), "{debug}");

    let outcome = queue
        .run_now(Action::AdmitSummary(admission))
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    assert_eq!(outcome["visibleChanged"], json!(true), "{outcome}");

    let (position, recap, revision) = summary_memory(&app.db, "native-admission").await;
    assert_eq!((position, revision), (1, 1));
    assert!(recap.contains("Ship the thing"), "{recap}");
    let visible = summary_visible(&app.db, "summary_agent", "summary_session").await;
    assert_eq!(
        visible.0.as_deref(),
        Some("The owner wants the thing shipped.")
    );
    assert_eq!(visible.1.as_deref(), Some("Building the thing"));
    assert_eq!(visible.2.as_deref(), Some("claude"));
    assert_eq!(visible.3.as_deref(), Some("complete"));
    assert_eq!(visible.4.as_deref(), Some("Ship the thing"));

    let recent = queue
        .snapshot()
        .recent
        .into_iter()
        .next()
        .expect("recent job");
    assert_eq!(recent.action, "admit_summary");
    assert_eq!(recent.project_id.as_deref(), Some("summary_project"));
    assert_eq!(recent.error, None);
    let stored = serde_json::to_string(&recent.result).expect("job result");
    assert!(!stored.contains("owner wants"), "{stored}");
    assert!(!stored.contains("Building"), "{stored}");

    // An append after preparation keeps the consumed prefix valid. A further
    // append before admission makes the fresh coverage catching-up.
    append_summary_prose(
        &history,
        &database,
        "admission-conversation",
        1,
        "User",
        "Second message",
    )
    .await;
    let batch = AutoSummaryHistory::new(&history)
        .prepare(
            &app.db,
            &identity,
            SummaryContext::default(),
            &SummaryMask::new(&[]),
        )
        .await
        .expect("prepare")
        .expect("batch");
    append_summary_prose(
        &history,
        &database,
        "admission-conversation",
        2,
        "User",
        "Third message",
    )
    .await;
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result(
            "A catch-up recap.",
            "Catching up",
            "Catch up title",
            "Catch up goal",
        ),
    )
    .expect("admission");
    let outcome = queue
        .run_now(Action::AdmitSummary(admission))
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    assert_eq!(outcome["visibleChanged"], json!(false), "{outcome}");
    let (position, recap, revision) = summary_memory(&app.db, "native-admission").await;
    assert_eq!((position, revision), (2, 2));
    assert!(recap.contains("Catch up goal"), "{recap}");
    let visible = summary_visible(&app.db, "summary_agent", "summary_session").await;
    assert_eq!(
        visible.0.as_deref(),
        Some("The owner wants the thing shipped.")
    );
    assert_eq!(visible.1.as_deref(), Some("Building the thing"));
    assert_eq!(visible.3.as_deref(), Some("complete"));
    assert_eq!(visible.4.as_deref(), Some("Ship the thing"));

    // The next batch covers the appended message, so the visible fields move.
    let batch = AutoSummaryHistory::new(&history)
        .prepare(
            &app.db,
            &identity,
            SummaryContext::default(),
            &SummaryMask::new(&[]),
        )
        .await
        .expect("prepare")
        .expect("batch");
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result("A fresh recap.", "Working", "Fresh title", "Fresh goal"),
    )
    .expect("admission");
    let outcome = queue
        .run_now(Action::AdmitSummary(admission))
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    assert_eq!(outcome["visibleChanged"], json!(true), "{outcome}");
    let (position, _, revision) = summary_memory(&app.db, "native-admission").await;
    assert_eq!((position, revision), (3, 3));
    let visible = summary_visible(&app.db, "summary_agent", "summary_session").await;
    assert_eq!(visible.0.as_deref(), Some("A fresh recap."));
    assert_eq!(visible.1.as_deref(), Some("Working"));
    assert_eq!(visible.3.as_deref(), Some("complete"));
    assert_eq!(visible.4.as_deref(), Some("Fresh title"));

    // Visible title/status fold the original before the bounded shape, so a
    // credential joined by folding is caught before substitution and the cap
    // stays final.
    append_summary_prose(
        &history,
        &database,
        "admission-conversation",
        3,
        "User",
        "Fourth message",
    )
    .await;
    let batch = AutoSummaryHistory::new(&history)
        .prepare(
            &app.db,
            &identity,
            SummaryContext::default(),
            &SummaryMask::new(&[]),
        )
        .await
        .expect("prepare")
        .expect("batch");
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result(
            "Visible summary stays.",
            "Working\nAPI_KEY=abcdefgh",
            "Title\nwith\nlines",
            "Fold goal",
        ),
    )
    .expect("admission");
    let outcome = queue
        .run_now(Action::AdmitSummary(admission))
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    let visible = summary_visible(&app.db, "summary_agent", "summary_session").await;
    assert_eq!(visible.0.as_deref(), Some("Visible summary stays."));
    assert_eq!(visible.4.as_deref(), Some("Title with lines"));
    let status = visible.1.as_deref().unwrap_or_default();
    assert!(!status.contains("abcdefgh"), "{status}");
    assert!(!status.contains('\n'), "{status}");
    assert!(status.chars().all(|c| c == '#'), "{status}");

    // A short ready vault value can otherwise mask the raw prefix and hide a
    // longer value joined by CR or ANSI. Both the visible summary and the
    // typed recap must withhold the whole field.
    {
        let vault = app.secrets.vault();
        for (id, value) in [
            ("overlap_short", "ReviewFixtureHead"),
            ("overlap_long", "ReviewFixtureHeadSyntheticRemainder"),
        ] {
            let sealed = vault
                .seal(id, &serde_json::json!({"value": value}).to_string())
                .expect("seal fixture");
            sqlx::query(
                "insert into session_secrets (id, project_id, session_id, name, kind, purpose,
                  status, allowed_hosts, uses, injection, ciphertext, expires_at, created_at,
                  updated_at)
                 values (?, 'summary_project', 'summary_session', ?, 'api_key', '', 'ready',
                   '[]', '[\"env\"]', null, ?, null, '2024-01-01T00:00:00Z',
                   '2024-01-01T00:00:00Z')",
            )
            .bind(id)
            .bind(id)
            .bind(sealed)
            .execute(app.db.write())
            .await
            .expect("ready vault values");
        }
    }

    append_summary_prose(
        &history,
        &database,
        "admission-conversation",
        4,
        "User",
        "Fifth message",
    )
    .await;
    let batch = AutoSummaryHistory::new(&history)
        .prepare(
            &app.db,
            &identity,
            SummaryContext::default(),
            &SummaryMask::new(&[]),
        )
        .await
        .expect("prepare")
        .expect("batch");
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result(
            "ReviewFixtureHead\rSyntheticRemainder",
            "Plain status",
            "Plain title",
            "ReviewFixtureHead\u{1b}[31mSyntheticRemainder",
        ),
    )
    .expect("admission");
    let outcome = queue
        .run_now(Action::AdmitSummary(admission))
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    let visible = summary_visible(&app.db, "summary_agent", "summary_session").await;
    let visible_summary = visible.0.as_deref().unwrap_or_default();
    assert!(
        !visible_summary.contains("ReviewFixtureHead"),
        "{visible_summary}"
    );
    assert!(
        !visible_summary.contains("SyntheticRemainder"),
        "{visible_summary}"
    );
    assert!(
        visible_summary.chars().all(|c| c == '#'),
        "{visible_summary}"
    );
    let (_, recap, _) = summary_memory(&app.db, "native-admission").await;
    assert!(!recap.contains("ReviewFixtureHead"), "{recap}");
    assert!(!recap.contains("SyntheticRemainder"), "{recap}");

    // Crossing exact known spans: longest-first substitution would consume
    // the second value's prefix, so the whole field is withheld.
    {
        let vault = app.secrets.vault();
        for (id, value) in [
            ("crossing_prefix", "SyntheticApprovalPrefix"),
            ("crossing_tail", "PrefixPrivateTail"),
        ] {
            let sealed = vault
                .seal(id, &serde_json::json!({"value": value}).to_string())
                .expect("seal fixture");
            sqlx::query(
                "insert into session_secrets (id, project_id, session_id, name, kind, purpose,
                  status, allowed_hosts, uses, injection, ciphertext, expires_at, created_at,
                  updated_at)
                 values (?, 'summary_project', 'summary_session', ?, 'api_key', '', 'ready',
                   '[]', '[\"env\"]', null, ?, null, '2024-01-01T00:00:00Z',
                   '2024-01-01T00:00:00Z')",
            )
            .bind(id)
            .bind(id)
            .bind(sealed)
            .execute(app.db.write())
            .await
            .expect("crossing vault values");
        }
    }

    append_summary_prose(
        &history,
        &database,
        "admission-conversation",
        5,
        "User",
        "Sixth message",
    )
    .await;
    let batch = AutoSummaryHistory::new(&history)
        .prepare(
            &app.db,
            &identity,
            SummaryContext::default(),
            &SummaryMask::new(&[]),
        )
        .await
        .expect("prepare")
        .expect("batch");
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result(
            "SyntheticApprovalPrefixPrivateTail",
            "Plain status",
            "Plain title",
            "SyntheticApprovalPrefix\rPrivateTail",
        ),
    )
    .expect("admission");
    let outcome = queue
        .run_now(Action::AdmitSummary(admission))
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    let visible = summary_visible(&app.db, "summary_agent", "summary_session").await;
    let visible_summary = visible.0.as_deref().unwrap_or_default();
    assert!(
        !visible_summary.contains("SyntheticApprovalPrefix"),
        "{visible_summary}"
    );
    assert!(
        !visible_summary.contains("PrivateTail"),
        "{visible_summary}"
    );
    assert!(
        visible_summary.chars().all(|c| c == '#'),
        "{visible_summary}"
    );
    let (_, recap, _) = summary_memory(&app.db, "native-admission").await;
    assert!(!recap.contains("SyntheticApprovalPrefix"), "{recap}");
    assert!(!recap.contains("PrivateTail"), "{recap}");

    queue.stop();
    worker.await.expect("queue worker");
}

/// Admission refuses work whose thread, settings, consumed prefix or observed
/// revision moved while the result waited. It keeps the raw result out of
/// queue diagnostics and reports a fixed, text-free error for a bad result.
#[tokio::test]
async fn auto_summary_admission_refuses_stale_and_invalid_results() {
    use patterm_harness::auto_summary::{SummaryContext, SummaryMemory, SummaryResult};
    use patterm_protocol::auto_summaries::{
        AutoSummarySettings, AutoSummarySettingsPatch, SummaryModelsPatch, SummaryProvider,
        SummaryReasoningPatch,
    };
    use patterm_server::auto_summaries::history::{
        AutoSummaryHistory, SummaryAdmission, SummaryIdentity, SummaryTarget,
    };
    use patterm_server::history::{Action, ImportQueue};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into harness_installations (id, harness, executable_path, version, status, discovered_at, last_checked_at)
         values ('harness_codex', 'codex', '/usr/bin/codex', '1', 'available',
           '2024-01-01T00:00:00Z', '2024-01-01T00:00:00Z');
         insert into projects (id, name, path, created_at, updated_at, kind) values
           ('summary_project', 'Summary', '/tmp/summary-refuse', 'now', 'now', 'workspace')",
    )
    .await
    .expect("project");
    seed_summary_agent(
        &app.db,
        "summary_agent",
        "summary_session",
        Some("native-refuse"),
        "running",
        "idle",
        "2024-01-01T00:00:00Z",
    )
    .await;

    let settings = AutoSummarySettings {
        enabled: true,
        provider: SummaryProvider::Codex,
        titles: true,
        ..AutoSummarySettings::default()
    };
    let settings_json = serde_json::to_string(&settings).expect("settings JSON");
    store_summary_settings(&app.db, &settings_json, "2024-01-01T00:00:00Z").await;
    let (settings, updated) = patterm_server::auto_summaries::settings_with_stamp(app)
        .await
        .expect("settings pair");
    let stamp = std::cell::RefCell::new(updated);

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = Arc::new(
        patterm_history::History::open(&database, patterm_history::Options::default())
            .await
            .expect("history"),
    );
    seed_summary_history(
        &history,
        "refuse-conversation",
        "summary_session",
        Some("native-refuse"),
        &[("user", "Goal: keep the refund")],
    )
    .await;
    publish_summary_prose(
        &database,
        "refuse-conversation",
        &[("User", "Goal: keep the refund")],
    )
    .await;

    let (queue, worker) = ImportQueue::start(
        app,
        history.clone(),
        Arc::new(|_: &patterm_server::history::Action, _: &serde_json::Value| {}),
    );

    let identity = SummaryIdentity {
        project_id: "summary_project",
        provider: "claude",
        session_id: "summary_session",
        resume_id: Some("native-refuse"),
    };
    let target = SummaryTarget {
        process_id: "summary_agent",
        session_id: "summary_session",
        harness: "claude",
        resume_id: Some("native-refuse"),
    };
    let result = || SummaryResult {
        title: Some("Refund status".to_owned()),
        status: Some("Keeping the refund".to_owned()),
        summary: "The owner wants the refund kept.".to_owned(),
        memory: Some(SummaryMemory {
            goal: "Keep the refund".to_owned(),
            decisions: String::new(),
            completed: String::new(),
            unresolved: String::new(),
        }),
    };

    let batch = AutoSummaryHistory::new(&history)
        .prepare(
            &app.db,
            &identity,
            SummaryContext::default(),
            &SummaryMask::new(&[]),
        )
        .await
        .expect("prepare")
        .expect("batch");
    // A target that moved off the prepared session/resume/harness is refused
    // even when the native source still resolves.
    assert!(
        SummaryAdmission::from_batch(
            &batch,
            SummaryTarget {
                session_id: "other_session",
                ..target
            },
            settings.clone(),
            stamp.borrow().clone(),
            result(),
        )
        .is_none()
    );
    assert!(
        SummaryAdmission::from_batch(
            &batch,
            SummaryTarget {
                resume_id: Some("other-native"),
                ..target
            },
            settings.clone(),
            stamp.borrow().clone(),
            result(),
        )
        .is_none()
    );
    assert!(
        SummaryAdmission::from_batch(
            &batch,
            SummaryTarget {
                harness: "codex",
                ..target
            },
            settings.clone(),
            stamp.borrow().clone(),
            result(),
        )
        .is_none()
    );

    let admission = || {
        SummaryAdmission::from_batch(
            &batch,
            target,
            settings.clone(),
            stamp.borrow().clone(),
            result(),
        )
        .expect("admission")
    };
    let patch = || AutoSummarySettingsPatch {
        enabled: Some(settings.enabled),
        provider: Some(settings.provider),
        models: Some(SummaryModelsPatch {
            claude: Some(settings.models.claude.clone()),
            codex: Some(settings.models.codex.clone()),
            opencode: Some(settings.models.opencode.clone()),
        }),
        reasoning: Some(SummaryReasoningPatch {
            claude: Some(settings.reasoning.claude.clone()),
            codex: Some(settings.reasoning.codex.clone()),
        }),
        interval_seconds: Some(settings.interval_seconds),
        titles: Some(settings.titles),
    };

    let original = admission();
    let queued = original.clone();
    original.cancel();
    refuse_summary_admission(&queue, queued).await;
    assert_eq!(summary_memory(&app.db, "native-refuse").await.2, 0);

    // A real identical save still invalidates, and so does a second fast save.
    for _ in 0..2 {
        let before = stamp.borrow().clone();
        let saved = patterm_server::auto_summaries::update(app, patch())
            .await
            .expect("identical settings save");
        assert_eq!(saved, settings);
        let (_, after) = patterm_server::auto_summaries::settings_with_stamp(app)
            .await
            .expect("save stamp");
        assert_ne!(before, after);
        refuse_summary_admission(&queue, admission()).await;
        assert_eq!(summary_memory(&app.db, "native-refuse").await.2, 0);
        *stamp.borrow_mut() = after;
    }

    {
        let changed = AutoSummarySettings {
            titles: false,
            interval_seconds: 60,
            ..settings.clone()
        };
        store_summary_settings(
            &app.db,
            &serde_json::to_string(&changed).expect("changed settings"),
            "2024-01-02T00:00:00Z",
        )
        .await;
    }
    refuse_summary_admission(&queue, admission()).await;
    assert_eq!(summary_memory(&app.db, "native-refuse").await.2, 0);
    store_summary_settings(&app.db, &settings_json, "2024-01-01T00:00:00Z").await;

    run_sql(
        &app.db,
        "update processes set status = 'closed' where id = 'summary_agent'",
    )
    .await
    .expect("closed");
    refuse_summary_admission(&queue, admission()).await;
    run_sql(
        &app.db,
        "update processes set status = 'running' where id = 'summary_agent'",
    )
    .await
    .expect("reopened");

    run_sql(
        &app.db,
        "insert into sessions (id, project_id, process_id, harness, session_role, resume_id, started_at)
         values ('newer_session', 'summary_project', null, 'claude', 'agent', 'native-refuse',
           '2024-01-02T00:00:00Z')",
    )
    .await
    .expect("newer session");
    refuse_summary_admission(&queue, admission()).await;
    run_sql(&app.db, "delete from sessions where id = 'newer_session'")
        .await
        .expect("newer session removed");

    run_sql(
        &app.db,
        "update auto_summary_memory set stale = 1 where native_id = 'native-refuse'",
    )
    .await
    .expect("stale");
    refuse_summary_admission(&queue, admission()).await;
    run_sql(
        &app.db,
        "update auto_summary_memory set stale = 0, paused = 1 where native_id = 'native-refuse'",
    )
    .await
    .expect("paused");
    refuse_summary_admission(&queue, admission()).await;
    run_sql(
        &app.db,
        "update auto_summary_memory set paused = 0 where native_id = 'native-refuse'",
    )
    .await
    .expect("fresh again");

    run_sql(
        &app.db,
        "update auto_summary_memory set revision = revision + 1
         where native_id = 'native-refuse'",
    )
    .await
    .expect("revision moved");
    refuse_summary_admission(&queue, admission()).await;
    run_sql(
        &app.db,
        "update auto_summary_memory set revision = revision - 1
         where native_id = 'native-refuse'",
    )
    .await
    .expect("revision restored");

    change_summary_prefix(&database, "refuse-conversation", 0, "changed").await;
    refuse_summary_admission(&queue, admission()).await;
    let first_hash = summary_hash("User\nGoal: keep the refund");
    change_summary_prefix(
        &database,
        "refuse-conversation",
        0,
        &summary_hash(&format!("\n{first_hash}")),
    )
    .await;

    history_execute(
        &database,
        "update conversations set project_id = 'other_project'
         where id = 'refuse-conversation'",
    )
    .await;
    refuse_summary_admission(&queue, admission()).await;
    history_execute(
        &database,
        "update conversations set project_id = 'summary_project'
         where id = 'refuse-conversation'",
    )
    .await;

    // A bad result fails with a fixed message; neither the result nor its
    // context reaches the queue snapshot.
    let empty = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        stamp.borrow().clone(),
        SummaryResult {
            title: Some("Secret title".to_owned()),
            status: Some("Secret status".to_owned()),
            summary: String::new(),
            memory: Some(SummaryMemory {
                goal: "Secret goal".to_owned(),
                decisions: String::new(),
                completed: String::new(),
                unresolved: String::new(),
            }),
        },
    )
    .expect("admission");
    let debug = format!("{empty:?}");
    assert!(!debug.contains("Secret"), "{debug}");
    let error = queue
        .run_now(Action::AdmitSummary(empty))
        .await
        .expect_err("empty summary");
    assert_eq!(error, "Summary admission failed.");
    let recent = queue
        .snapshot()
        .recent
        .into_iter()
        .next()
        .expect("recent job");
    assert_eq!(recent.error.as_deref(), Some("Summary admission failed."));
    let log = serde_json::to_string(&recent).expect("recent job JSON");
    assert!(!log.contains("Secret"), "{log}");
    assert!(!log.contains("refund"), "{log}");

    history
        .writer()
        .delete_conversation("refuse-conversation")
        .await
        .expect("deleted history");
    refuse_summary_admission(&queue, admission()).await;

    queue.stop();
    worker.await.expect("queue worker");
}

/// A history snapshot older than an append must not invalidate the newer
/// cursor it reads from app.db. The one-reader pool proves the fresh check
/// releases the superseded snapshot before acquiring another.
#[tokio::test]
async fn auto_summary_history_superseded_snapshot_keeps_appended_cursor() {
    use patterm_history::Options;
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, Coverage, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('summary_project', 'Race', '/tmp/race', 'now', 'now', 'workspace')",
    )
    .await
    .expect("project");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(
        &database,
        Options {
            readers: 1,
            ..Options::default()
        },
    )
    .await
    .expect("history");
    let first = "First race message";
    let second = "Second race message";
    seed_summary_history(
        &history,
        "race-conversation",
        "race-session",
        Some("native-race"),
        &[("user", first)],
    )
    .await;
    publish_summary_prose(&database, "race-conversation", &[("User", first)]).await;

    let first_hash = summary_hash(&format!("User\n{first}"));
    let first_prefix = summary_hash(&format!("\n{first_hash}"));
    run_sql(
        &app.db,
        &format!(
            "insert into auto_summary_memory
               (project_id, provider, native_id, position, byte_offset, prefix_hash,
                message_hash, recap, origin, stale, paused, revision)
             values ('summary_project', 'claude', 'native-race', 1, 0, '{first_prefix}',
                '', '{{}}', 'beginning', 0, 0, 1)"
        ),
    )
    .await
    .expect("state");

    {
        let summary = AutoSummaryHistory::new(&history);
        let identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "race-session",
            resume_id: Some("native-race"),
        };
        // A resolves the thread at one row and keeps the pool's only reader.
        let mut a = summary.snapshot().await.expect("snapshot");
        let a_thread = a
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("race conversation");
        assert_eq!(a_thread.source().message_count, 1);

        // B appends and saves the newer cursor without another history reader.
        append_summary_prose(&history, &database, "race-conversation", 1, "User", second).await;
        let second_hash = summary_hash(&format!("User\n{second}"));
        let second_prefix = summary_hash(&format!("{first_prefix}\n{second_hash}"));
        run_sql(
            &app.db,
            &format!(
                "update auto_summary_memory set position = 2, byte_offset = 0,
                   prefix_hash = '{second_prefix}', message_hash = '', revision = 2,
                   updated_at = '2024-01-01T00:00:02Z'
                 where project_id = 'summary_project' and provider = 'claude'
                   and native_id = 'native-race' and revision = 1 and stale = 0 and paused = 0"
            ),
        )
        .await
        .expect("B cursor");

        // A sees app position 2 against its one-row snapshot. It must abandon the
        // superseded read and leave B's valid cursor untouched.
        assert!(a.load(&app.db, &identity).await.expect("load").is_none());
        drop(a);

        let mut check = summary.snapshot().await.expect("snapshot");
        let current_thread = check
            .load(&app.db, &identity)
            .await
            .expect("load")
            .expect("race conversation");
        let current = current_thread.source();
        assert_eq!(current.message_count, 2);
        let state = current_thread.state();
        assert_eq!(
            (state.position, state.byte_offset, state.revision),
            (2, 0, 2)
        );
        assert!(!state.stale && !state.paused);
        assert_eq!(Coverage::of(current, state), Coverage::Complete);
    }
}

async fn replace_and_relink_summary(
    history: &patterm_history::History,
    database: &std::path::Path,
    conversation_id: &str,
    project_id: &str,
    label: &str,
    text: &str,
) {
    history
        .writer()
        .replace_messages(
            conversation_id,
            &[patterm_history::NewMessage {
                id: format!("{conversation_id}-0"),
                seq: 0,
                role: "user".into(),
                kind: "message".into(),
                text: text.into(),
                metadata: "{}".into(),
                created_at: "2024-01-01T00:00:00Z".into(),
                ..patterm_history::NewMessage::default()
            }],
        )
        .await
        .expect("replaced message");

    use sqlx::Connection as _;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(database))
            .await
            .expect("history connection");
    let message_hash = summary_hash(&format!("{label}\n{text}"));
    let prefix = summary_hash(&format!("\n{message_hash}"));
    sqlx::query("insert into summary_prose values (?, 0, ?, ?, ?, ?, ?)")
        .bind(conversation_id)
        .bind(format!("{conversation_id}-0"))
        .bind(label)
        .bind(text.len() as i64)
        .bind(&message_hash)
        .bind(&prefix)
        .execute(&mut connection)
        .await
        .expect("replaced prose");
    sqlx::query(
        "update summary_prose_sources set revision = revision + 1, message_count = 1,
          total_bytes = ?, content_hash = ? where conversation_id = ?",
    )
    .bind(text.len() as i64)
    .bind(&prefix)
    .bind(conversation_id)
    .execute(&mut connection)
    .await
    .expect("replaced source");
    sqlx::query("update conversations set project_id = ? where id = ?")
        .bind(project_id)
        .bind(conversation_id)
        .execute(&mut connection)
        .await
        .expect("relinked conversation");
}

/// Copies the synthetic transcripts into `home`, filling in `<root>`.
fn copy_home(from: &std::path::Path, to: &std::path::Path, root: &str) {
    for entry in std::fs::read_dir(from).expect("fixture home") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            std::fs::create_dir_all(&target).expect("directory");
            copy_home(&entry.path(), &target, root);
        } else {
            let text = std::fs::read_to_string(entry.path()).expect("transcript");
            std::fs::write(target, text.replace("<root>", root)).expect("copy");
        }
    }
}

fn no_mask() -> SummaryMask {
    SummaryMask::new(&[])
}

/// Runs `;`-separated statements against app.db.
async fn run_sql(db: &patterm_server::database::Database, sql: &str) -> AppResult<()> {
    for statement in sql
        .split(';')
        .map(str::trim)
        .filter(|statement| !statement.is_empty())
    {
        sqlx::query(sqlx::AssertSqlSafe(statement.to_owned()))
            .execute(db.write())
            .await?;
    }
    Ok(())
}

async fn mcp_request(socket: &std::path::Path, request: &serde_json::Value) -> serde_json::Value {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
    let mut line = request.clone();
    line["version"] = json!(2);
    line["id"] = json!(1);
    let stream = tokio::net::UnixStream::connect(socket)
        .await
        .expect("MCP socket");
    let (read, mut write) = stream.into_split();
    write
        .write_all(format!("{line}\n").as_bytes())
        .await
        .expect("request");
    let mut reply = String::new();
    tokio::io::BufReader::new(read)
        .read_line(&mut reply)
        .await
        .expect("reply");
    let mut reply: serde_json::Value = serde_json::from_str(&reply).expect("JSON reply");
    reply.as_object_mut().expect("object").remove("id");
    reply
}

/// Model prices are the process's, so the test that sets them and the
/// goldens, captured unpriced, take turns.
static PRICES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Synthetic usage at 2026-12-03T12:00:00Z: a Codex week and 5-hour window
/// from transcripts, with last week's readings; live Claude windows; priced,
/// unpriced and free models; a subagent and free reviews under their thread;
/// and OpenCode GPT usage, which Codex's quota counts.
const USAGE_HISTORY: &str = r#"insert into conversations (id, provider, provider_conversation_id, project_id, title, metadata, status, started_at, updated_at, created_at, imported_at) values ('c_codex_a', 'codex', 'thread-a', 'project_u', 'Refactor parser', '{}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z'), ('c_codex_review', 'codex', 'thread-r', null, 'Review', '{"parentThreadId":"thread-a"}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z'), ('c_codex_sub', 'codex', 'thread-s', null, 'Subagent', '{"parentThreadId":"thread-a"}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z'), ('c_codex_b', 'codex', 'thread-b', null, 'Scratch', '{}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z'), ('c_open', 'opencode', 'ses-o', null, 'OpenCode work', '{}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z'), ('c_claude', 'claude', 'claude-1', 'project_u', 'Claude task', '{}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z');
insert into conversation_usage (conversation_id, provider, model, occurred_at, input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens, output_tokens, reasoning_tokens, subagent) values ('c_codex_a', 'codex', 'gpt-6-sol', '2026-11-29T23:00:00.000Z', 1000, 5000, 0, 0, 200, 0, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-12-01T05:00:00.000Z', 2000, 1000, 0, 0, 300, 50, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-12-02T11:00:00.000Z', 1500, 0, 0, 0, 100, 0, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-12-03T11:00:00.000Z', 800, 200, 0, 0, 50, 0, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-12-03T11:45:00.000Z', 500, 0, 0, 0, 40, 0, 0), ('c_codex_review', 'codex', 'codex-auto-review', '2026-12-02T10:00:00.000Z', 300, 0, 0, 0, 20, 0, 0), ('c_codex_review', 'codex', 'codex-auto-review', '2026-12-03T11:30:00.000Z', 100, 0, 0, 0, 10, 0, 0), ('c_codex_sub', 'codex', 'gpt-6-sol', '2026-12-01T10:00:00.000Z', 400, 0, 0, 0, 60, 0, 0), ('c_codex_b', 'codex', 'gpt-unknown-x', '2026-12-01T20:00:00.000Z', 1000, 0, 0, 0, 100, 0, 0), ('c_open', 'opencode', 'gpt-6-sol', '2026-12-02T16:00:00.000Z', 600, 100, 0, 0, 80, 0, 0), ('c_open', 'opencode', 'claude-opus-5-5', '2026-12-02T16:00:00.000Z', 500, 0, 0, 0, 50, 0, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-11-24T00:00:00.000Z', 3000, 0, 0, 0, 300, 0, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-11-25T07:00:00.000Z', 2000, 0, 0, 0, 200, 0, 0), ('c_claude', 'claude', 'claude-opus-5-5', '2026-12-03T08:30:00.000Z', 100, 2000, 300, 100, 120, 30, 0), ('c_claude', 'claude', 'claude-opus-5-5', '2026-12-03T10:00:00.000Z', 50, 500, 0, 0, 60, 0, 0), ('c_claude', 'claude', 'claude-haiku-4-5', '2026-12-03T10:30:00.000Z', 30, 0, 0, 0, 10, 0, 1);
insert into provider_rate_limits (provider, limit_key, label, used_percent, window_minutes, resets_at, observed_at) values ('codex', 'secondary', 'Weekly limit', 31, 10080, '2026-12-06T12:00:00.000Z', '2026-12-03T11:48:00.000Z'), ('codex', 'primary', '5h limit', 8, 300, '2026-12-03T14:00:00.000Z', '2026-12-03T11:48:00.000Z');
insert into provider_rate_limit_readings (provider, label, used_percent, observed_at) values ('codex', 'Weekly limit', 2, '2026-11-23T12:00:00.000Z'), ('codex', 'Weekly limit', 20, '2026-11-24T12:00:00.000Z'), ('codex', 'Weekly limit', 35, '2026-11-25T12:00:00.000Z'), ('codex', 'Weekly limit', 3, '2026-11-29T18:00:00.000Z'), ('codex', 'Weekly limit', 6, '2026-11-30T04:00:00.000Z'), ('codex', 'Weekly limit', 12, '2026-12-01T08:00:00.000Z'), ('codex', 'Weekly limit', 20, '2026-12-02T12:00:00.000Z'), ('codex', 'Weekly limit', 27, '2026-12-03T11:06:00.000Z'), ('codex', 'Weekly limit', 31, '2026-12-03T11:48:00.000Z'), ('codex', '5h limit', 2, '2026-12-03T10:00:00.000Z'), ('codex', '5h limit', 5, '2026-12-03T11:00:00.000Z'), ('codex', '5h limit', 8, '2026-12-03T11:48:00.000Z');"#;
const USAGE_APP: &str = r#"insert into harness_rate_limits (harness, label, used_percent, resets_at, observed_at) values ('claude', '5h limit', 45, '2026-12-03T13:00:00.000Z', '2026-12-03T11:55:00.000Z'), ('claude', 'Weekly limit', 18, '2026-12-08T12:00:00.000Z', '2026-12-03T11:55:00.000Z');
insert into harness_rate_limit_readings (harness, label, used_percent, observed_at) values ('claude', '5h limit', 10, '2026-12-03T08:00:00.000Z'), ('claude', '5h limit', 22, '2026-12-03T09:00:00.000Z'), ('claude', '5h limit', 35, '2026-12-03T10:12:00.000Z'), ('claude', '5h limit', 45, '2026-12-03T11:55:00.000Z'), ('claude', 'Weekly limit', 15, '2026-12-03T09:00:00.000Z'), ('claude', 'Weekly limit', 18, '2026-12-03T11:55:00.000Z');"#;

/// The TypeScript `UsageService.summary(7, now)` on the same rows and prices
/// gave these figures.
#[tokio::test]
async fn usage_and_quota_attribution_match_the_typescript_server() {
    let _prices = PRICES.lock().await;
    let server = server(None).await;
    let home = tempfile::tempdir().expect("history home");
    let data_dir = server._data.path().to_path_buf();
    server
        .app
        .history
        .start(
            &server.app,
            &data_dir,
            &patterm_server::history::HistoryHome::Isolated(home.path().to_path_buf()),
            false,
        )
        .await
        .expect("history");
    {
        use sqlx::Connection as _;
        let mut connection = sqlx::SqliteConnection::connect(&format!(
            "sqlite://{}",
            data_dir.join("history.db").display()
        ))
        .await
        .expect("history.db");
        sqlx::raw_sql(USAGE_HISTORY)
            .execute(&mut connection)
            .await
            .expect("history rows");
    }
    let summaries = async {
        run_sql(
            &server.app.db,
            "insert into projects (id, name, path, created_at, updated_at, kind) values ('project_u', 'Usage project', '/tmp/usage-project', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace')",
        )
        .await?;
        run_sql(&server.app.db, USAGE_APP).await?;
        let price = |input, output, cache_read, cache_write, cache_write_1h| {
            patterm_server::usage::prices::ModelPrice {
                input,
                output,
                cache_read,
                cache_write,
                cache_write_1h,
            }
        };
        patterm_server::usage::prices::apply(&patterm_server::usage::prices::ModelPriceCatalog {
            refreshed_at: Some("parity".into()),
            prices: [
                ("claude-opus-5-5".to_owned(), price(4.0, 20.0, 0.2, 5.0, 8.0)),
                (
                    "claude-haiku-4-5".to_owned(),
                    price(1.0, 5.0, 0.1, 1.25, 2.0),
                ),
                ("gpt-6-sol".to_owned(), price(2.0, 10.0, 0.2, 2.0, 2.0)),
            ]
            .into(),
            ..Default::default()
        });
        let now = 1_796_299_200_000;
        // Saved plan settings drive the summary's subscription comparison.
        run_sql(
            &server.app.db,
            r#"insert into settings (key, value, updated_at) values ('usage_plans.v1', '{"currency":"EUR","usdRate":2.0,"plans":{"claude":20.0,"codex":100.0,"agy":null},"runawayAlerts":false}', '2026-12-03T12:00:00.000Z')"#,
        )
        .await?;
        let plain =
            serde_json::to_value(server.app.usage.summary(&server.app, 7, now, false).await?)?;
        let detail =
            serde_json::to_value(server.app.usage.summary(&server.app, 7, now, true).await?)?;
        patterm_server::usage::prices::apply(&Default::default());
        Ok::<_, patterm_server::AppError>((plain, detail))
    }
    .await;
    patterm_server::usage::prices::apply(&Default::default());
    let (plain, detail) = summaries.expect("summaries");
    let close = |value: &serde_json::Value, expected: f64| {
        value
            .as_f64()
            .is_some_and(|value| (value - expected).abs() < 1e-9)
    };
    let totals = &plain["totals"];
    assert_eq!(
        [
            &totals["inputTokens"],
            &totals["cacheReadTokens"],
            &totals["outputTokens"],
            &totals["responses"],
            &totals["unpricedTokens"]
        ],
        [
            &json!(8880),
            &json!(8800),
            &json!(1200),
            &json!(14),
            &json!(1100)
        ]
    );
    assert!(
        close(&totals["costUsd"], 0.03274),
        "API cost {}",
        totals["costUsd"]
    );
    let limit = |harness: &str, label: &str| {
        plain["limits"]
            .as_array()
            .and_then(|limits| {
                limits.iter().find(|limit| {
                    limit["harness"] == json!(harness) && limit["label"] == json!(label)
                })
            })
            .cloned()
            .unwrap_or_else(|| panic!("{harness} {label}"))
    };
    // (used, unseen, attributed, value, priced points, [(thread, points, cost, responses, free, last hour)])
    type Expected<'a> = (
        f64,
        f64,
        f64,
        f64,
        f64,
        &'a [(&'a str, f64, f64, i64, i64, f64)],
    );
    let expected: [(&str, &str, Expected); 4] = [
        (
            "claude",
            "5h limit",
            (
                45.0,
                20.0,
                45.0,
                0.00658,
                25.0,
                &[("c_claude", 25.0, 0.00658, 3, 0, 0.0)],
            ),
        ),
        (
            "claude",
            "Weekly limit",
            (
                18.0,
                0.0,
                18.0,
                0.00658,
                18.0,
                &[("c_claude", 18.0, 0.00658, 3, 0, 0.0)],
            ),
        ),
        (
            "codex",
            "5h limit",
            (
                8.0,
                2.0,
                8.0,
                0.00354,
                6.0,
                &[("c_codex_a", 6.0, 0.00354, 2, 1, 6.0)],
            ),
        ),
        (
            "codex",
            "Weekly limit",
            (
                31.0,
                3.0,
                31.0,
                0.02316,
                26.0,
                &[
                    (
                        "c_codex_a",
                        22.600_961_538_461_537,
                        0.02114,
                        6,
                        2,
                        7.600_961_538_461_538,
                    ),
                    ("c_open", 3.399_038_461_538_461, 0.00202, 1, 0, 0.0),
                    ("c_codex_b", 2.0, 0.0, 1, 0, 0.0),
                ],
            ),
        ),
    ];
    for (harness, label, (used, unseen, attributed, value, points, threads)) in expected {
        let limit = limit(harness, label);
        let attribution = &limit["history"]["attribution"];
        assert!(close(&limit["usedPercent"], used), "{harness} {label} used");
        assert!(
            close(&attribution["unseenPercent"], unseen),
            "{harness} {label} unseen: {}",
            attribution["unseenPercent"]
        );
        assert!(
            close(&attribution["attributedPercent"], attributed),
            "{harness} {label} attributed"
        );
        assert!(
            close(&attribution["valueUsd"], value),
            "{harness} {label} value: {}",
            attribution["valueUsd"]
        );
        assert!(
            close(&attribution["valuePoints"], points),
            "{harness} {label} priced points"
        );
        let found = attribution["threads"].as_array().expect("threads");
        assert_eq!(found.len(), threads.len(), "{harness} {label} threads");
        for (thread, (id, percent, cost, responses, free, last_hour)) in found.iter().zip(threads) {
            assert_eq!(
                thread["conversationId"],
                json!(id),
                "{harness} {label} ranking"
            );
            assert!(
                close(&thread["percent"], *percent),
                "{harness} {label} {id} points: {}",
                thread["percent"]
            );
            assert!(
                close(&thread["costUsd"], *cost),
                "{harness} {label} {id} cost"
            );
            assert_eq!(
                [&thread["responses"], &thread["freeResponses"]],
                [&json!(responses), &json!(free)],
                "{harness} {label} {id} responses"
            );
            assert!(
                close(&thread["lastHourPercent"], *last_hour),
                "{harness} {label} {id} last hour"
            );
        }
    }
    // The pace over the last seventh of each window, as JavaScript counts it.
    for (harness, label, projected) in [
        ("claude", "5h limit", Some(58.999_999_999_430_34)),
        ("claude", "Weekly limit", None),
        ("codex", "5h limit", Some(16.399_999_999_658_203)),
        ("codex", "Weekly limit", Some(64.0)),
    ] {
        let found = &limit(harness, label)["projectedPercent"];
        match projected {
            Some(projected) => assert!(close(found, projected), "{harness} {label} pace: {found}"),
            None => assert!(found.is_null(), "{harness} {label} has no pace"),
        }
    }
    // Subscription prices, currency and the USD rate become the page's plan values
    // from the same weekly windows and attribution history.
    let claude_week = limit("claude", "Weekly limit");
    let codex_week = limit("codex", "Weekly limit");
    let plans = plain["plans"].as_array().expect("plans");
    assert_eq!(plans.len(), 2, "{plans:?}");
    let plan = |harness: &str| {
        plans
            .iter()
            .find(|plan| plan["harness"] == json!(harness))
            .unwrap_or_else(|| panic!("{harness} plan"))
    };
    for (harness, price, week) in [
        ("claude", 20.0, &claude_week),
        ("codex", 100.0, &codex_week),
    ] {
        let plan = plan(harness);
        let per_point = week["history"]["valuePerPointUsd"]
            .as_f64()
            .expect("weekly value per point");
        let weekly = per_point * 100.0;
        let monthly = weekly * (52.0 / 12.0) * 2.0;
        assert_eq!(plan["label"], json!("Weekly limit"));
        assert_eq!(plan["currency"], json!("EUR"));
        assert!(close(&plan["monthlyPrice"], price), "{harness} price");
        assert!(
            close(&plan["valuePerPointUsd"], per_point),
            "{harness} per point"
        );
        assert!(
            close(&plan["weeklyCapacityUsd"], weekly),
            "{harness} weekly"
        );
        assert!(
            close(&plan["monthlyCapacity"], monthly),
            "{harness} monthly"
        );
        assert!(
            close(&plan["valuePerUnit"], monthly / price),
            "{harness} value"
        );
    }
    // Last week's Codex peak was 35%, leaving 65% unused at reset.
    let unused = &plan("codex")["unusedAtLastReset"];
    let codex_per_point = codex_week["history"]["valuePerPointUsd"]
        .as_f64()
        .expect("codex weekly value");
    assert!(close(&unused["percent"], 65.0), "unused percent {unused}");
    assert!(
        close(&unused["value"], 65.0 * codex_per_point * 2.0),
        "unused value {unused}"
    );
    assert!(
        plan("claude")["unusedAtLastReset"].is_null()
            || close(
                &plan("claude")["unusedAtLastReset"]["percent"],
                100.0
                    - claude_week["history"]["previousPeak"]
                        .as_f64()
                        .unwrap_or(100.0)
            )
    );

    // Agents get the window's points without the page's chart series: each
    // thread's cumulative share and last week's readings.
    let codex_week = limit("codex", "Weekly limit");
    assert_eq!(
        codex_week["history"]["points"].as_array().map(Vec::len),
        Some(7)
    );
    assert!(
        codex_week["history"]["attribution"]
            .get("cumulative")
            .is_none()
    );
    assert!(codex_week["history"]["previous"].is_null());
    let page_week = detail["limits"]
        .as_array()
        .and_then(|limits| {
            limits.iter().find(|limit| {
                limit["harness"] == json!("codex") && limit["label"] == json!("Weekly limit")
            })
        })
        .expect("page week");
    assert_eq!(page_week["history"]["lengthMinutes"], json!(10080));
    assert_eq!(
        page_week["history"]["points"].as_array().map(Vec::len),
        Some(7)
    );
    assert_eq!(
        page_week["history"]["previous"]["points"]
            .as_array()
            .map(Vec::len),
        Some(4)
    );
    assert!(page_week["history"]["attribution"]["cumulative"].is_array());
    assert!(
        close(&page_week["history"]["previousPeak"], 35.0),
        "previous peak {}",
        page_week["history"]["previousPeak"]
    );
}

#[tokio::test]
async fn mcp_focus_and_opencode_bridge_auth() {
    let server = server_with(48018, None, None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-mcp-auth-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    let socket = server._data.path().join("mcp.sock");
    run_sql(&server.app.db, &mcp_fixture(&root))
        .await
        .expect("fixture");
    let mcp =
        patterm_server::mcp::McpSocket::start(&socket, server.app.0.clone()).expect("MCP socket");

    // Focus tools are advertised as in TypeScript, but only the owning bot
    // or assistant can read or change Focus.
    for (tool, args) in [
        ("assistant_focus", json!({})),
        ("assistant_focus_set", json!({"enabled": true})),
    ] {
        let reply = mcp_request(
            &socket,
            &json!({"tool": tool, "identity": "identity-orch", "args": args}),
        )
        .await;
        assert!(
            reply["error"]
                .as_str()
                .is_some_and(|error| error.contains("only the assistant and bots")),
            "{tool}: {reply}"
        );
    }

    // OpenCode's shared bridge lists what a local OpenCode agent may call:
    // not role-gated tools, nor `execute`, since OpenCode has its own code
    // mode. A token that isn't the saved one lists nothing.
    let token = "6f1c2b9e-3d4a-4c5b-8e7f-0a1b2c3d4e5f";
    let token_file = server._data.path().join("opencode-bridge-token");
    std::fs::write(&token_file, token).expect("bridge token");
    std::fs::set_permissions(
        &token_file,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .expect("owner-only token");
    let bridged = mcp_request(
        &socket,
        &json!({ "op": "catalog", "opencodeBridge": token }),
    )
    .await;
    let names: Vec<&str> = bridged["result"]
        .as_array()
        .expect("bridge catalogue")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for local in [
        "spawn_agent",
        "send_message",
        "get_conversation_output",
        "whoami",
    ] {
        assert!(
            names.contains(&local),
            "bridge catalogue lacks {local}: {names:?}"
        );
    }
    for gated in ["agent_request_reply", "assistant_overview", "execute"] {
        assert!(!names.contains(&gated), "bridge catalogue lists {gated}");
    }
    let forged = mcp_request(
        &socket,
        &json!({ "op": "catalog", "opencodeBridge": "6f1c2b9e-0000-4c5b-8e7f-0a1b2c3d4e5f" }),
    )
    .await;
    assert_eq!(forged["error"], json!("Invalid OpenCode bridge identity"));
    let call = mcp_request(
        &socket,
        &json!({ "tool": "whoami", "args": {}, "opencodeBridge": token, "opencodeSessionId": "ses_unknown" }),
    )
    .await;
    assert_eq!(
        call["error"],
        json!("OpenCode session is not attached to one active Patterm agent")
    );
    mcp.stop();
}

/// `discord_reply` and `discord_history` are listed only for a bot with Discord on: an assistant's
/// own bot, a bot's own id, or, without an identity, when any bot has it on.
/// The runtime handler still decides whether a reply may be sent.
#[tokio::test]
async fn mcp_catalogue_lists_discord_reply_only_for_enabled_bots() {
    use patterm_server::mcp::Caller;

    let server = server_with(48020, None, None).await;
    let tools = &server.app.mcp_tools;
    let caller = |role: &str, bot_id: Option<&str>| Caller {
        session_id: "session".to_owned(),
        project_id: "project".to_owned(),
        process_id: None,
        session_role: role.to_owned(),
        bot_id: bot_id.map(str::to_owned),
        harness: Some("codex".to_owned()),
        cwd: None,
        worktree_id: None,
        title: None,
        parent_process_id: None,
        project_path: None,
    };
    let listed = |caller: Option<&Caller>| -> Vec<&'static str> {
        tools.listed(caller).map(|tool| tool.name).collect()
    };
    let helper = caller("bot", Some("helper"));
    let assistant = caller("assistant", Some("helper"));
    let assistant_default = caller("assistant", None);
    let orchestrator = caller("orchestrator", None);

    // No bot has Discord on.
    assert!(!listed(None).contains(&"discord_reply"));
    assert!(!listed(Some(&Caller::opencode_bridge())).contains(&"discord_reply"));
    assert!(!listed(Some(&helper)).contains(&"discord_reply"));

    let avatars = r#"{"kind":"mark","look":{"color":"graphite","shape":"circle","finish":"soft","marking":"none","eyes":"sparkle","mouth":"smile","cheeks":false,"hat":"none","accent":"violet","idle":"blink"}}"#;
    let enable = |enabled: bool| {
        format!(
            "insert into settings (key, value, updated_at) values ('bots.v1', '{{\"bots\":[{{\"id\":\"helper\",\"name\":\"Helper\",\"avatar\":{avatars},\"purview\":{{\"kind\":\"all\"}},\"discord\":{{\"enabled\":{enabled}}}}}]}}', '2026-12-01T00:00:00.000Z') on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at"
        )
    };
    run_sql(&server.app.db, &enable(true))
        .await
        .expect("enable Discord");
    tools
        .refresh_availability(&server.app.db)
        .await
        .expect("enable Discord");

    assert!(listed(None).contains(&"discord_reply"));
    assert!(listed(Some(&Caller::opencode_bridge())).contains(&"discord_reply"));
    assert!(listed(Some(&helper)).contains(&"discord_reply"));
    assert!(listed(Some(&assistant)).contains(&"discord_reply"));
    assert!(listed(Some(&helper)).contains(&"discord_history"));
    let other = caller("bot", Some("other"));
    assert!(!listed(Some(&other)).contains(&"discord_reply"));
    assert!(!listed(Some(&other)).contains(&"discord_history"));
    assert!(!listed(Some(&orchestrator)).contains(&"discord_history"));
    assert!(!listed(Some(&assistant_default)).contains(&"discord_reply"));
    assert!(!listed(Some(&orchestrator)).contains(&"discord_reply"));

    run_sql(&server.app.db, &enable(false))
        .await
        .expect("disable Discord");
    tools
        .refresh_availability(&server.app.db)
        .await
        .expect("disable Discord");

    assert!(!listed(None).contains(&"discord_reply"));
    assert!(!listed(Some(&helper)).contains(&"discord_reply"));
    assert!(!listed(Some(&helper)).contains(&"discord_history"));
}

/// Serializes contract tests that read or toggle the process-global
/// `figures::ENABLED` switch so concurrent test runs cannot race on it.
static FIGURES_SWITCH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Bots and the assistant answer in text: the figure tools leave their
/// catalogue, help and execute, and refuse direct calls. Project agents
/// keep them.
#[tokio::test]
async fn figure_tools_are_off_for_bots_and_the_assistant() {
    let _figures_lock = FIGURES_SWITCH_LOCK.lock().await;
    let server = server_with(48021, None, None).await;
    patterm_server::figures::enabled(&server.app.db)
        .await
        .expect("init figures switch");
    let fixture = tempfile::Builder::new()
        .prefix("patterm-mcp-figures-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    let socket = server._data.path().join("mcp.sock");
    run_sql(
        &server.app.db,
        &format!(
            "{}
             insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, created_at, updated_at) values
               ('process_20', 'project_alpha', null, 'agent', 'Helper bot', 'running', '{root}/alpha', '2026-12-01T01:00:04.000Z', '2026-12-01T01:00:04.000Z'),
               ('process_21', 'project_alpha', null, 'agent', 'Assistant', 'running', '{root}/alpha', '2026-12-01T01:00:05.000Z', '2026-12-01T01:00:05.000Z');
             insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, cwd, mcp_identity, display_name) values
               ('session_bot', 'project_alpha', 'process_20', 'claude', 'bot', 'helper', '2026-12-01T01:00:04.000Z', '{root}/alpha', 'identity-bot', 'Helper bot'),
               ('session_assistant', 'project_alpha', 'process_21', 'codex', 'assistant', 'assistant', '2026-12-01T01:00:05.000Z', '{root}/alpha', 'identity-assistant', 'Assistant');",
            mcp_fixture(&root)
        ),
    )
    .await
    .expect("fixture");
    let _mcp =
        patterm_server::mcp::McpSocket::start(&socket, server.app.0.clone()).expect("MCP socket");
    // Code-mode help looks for an unknown Patterm tool on external servers.
    server
        .app
        .external
        .start(&server.app.0)
        .await
        .expect("external MCP");
    let figure_tools = [
        "html_render",
        "html_preview",
        "template_list",
        "template_get",
        "template_publish",
    ];
    // Offered to nobody. An agent that still knows one is told what replaced it.
    let retired_tools = [
        ("figure_render", "html_render"),
        ("figure_template_list", "template_list"),
        ("figure_template_get", "template_list"),
        ("figure_template_publish", "template_list"),
    ];

    for (identity, allowed) in [
        ("identity-orch", true),
        ("identity-child", true),
        ("identity-bot", false),
        ("identity-assistant", false),
    ] {
        let catalogue =
            mcp_request(&socket, &json!({ "op": "catalog", "identity": identity })).await;
        let names: Vec<&str> = catalogue["result"]
            .as_array()
            .expect("catalogue")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(names.contains(&"session_context"), "{identity}: {names:?}");
        for tool in figure_tools {
            assert_eq!(
                names.contains(&tool),
                allowed,
                "{identity} catalogue: {tool}"
            );
        }
        for (tool, replacement) in retired_tools {
            assert!(!names.contains(&tool), "{identity} catalogue: {tool}");
            let expected = if allowed {
                replacement
            } else {
                "not available to bots"
            };
            for request in [
                json!({ "tool": tool, "identity": identity, "args": {} }),
                json!({ "tool": "help", "identity": identity, "args": { "tool": tool } }),
            ] {
                let reply = mcp_request(&socket, &request).await;
                assert!(
                    reply["error"]
                        .as_str()
                        .is_some_and(|error| error.contains(expected)),
                    "{identity} {tool}: {reply}"
                );
            }
        }
        if allowed {
            let ran = mcp_request(
                &socket,
                &json!({
                    "tool": "execute",
                    "identity": identity,
                    "args": { "code": "return await patterm.figure_render({ title: 'Old', script: 'x' })" }
                }),
            )
            .await;
            assert_eq!(ran["result"]["ok"], false, "{identity}: {ran}");
            assert!(
                ran["result"]["error"]["message"]
                    .as_str()
                    .is_some_and(|error| error.contains("html_render")),
                "{identity}: {ran}"
            );
        }

        let listed = mcp_request(
            &socket,
            &json!({ "tool": "help", "identity": identity, "args": { "query": "html_render" } }),
        )
        .await;
        // A search gives signatures; the bare list doesn't.
        assert!(
            listed["result"]["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().all(|tool| tool["signature"].is_string())),
            "{identity}: {listed}"
        );
        let listed = listed["result"].to_string();
        assert_eq!(
            listed.contains("template_get"),
            allowed,
            "{identity} help list: {listed}"
        );
        let all = mcp_request(
            &socket,
            &json!({ "tool": "help", "identity": identity, "args": {} }),
        )
        .await;
        let all = all["result"]["tools"].as_array().expect("tools").clone();
        assert!(all.len() > 50, "{identity}: {} tools", all.len());
        for tool in &all {
            let fields = tool.as_object().expect("tool");
            assert!(
                fields.len() == 2 && tool["name"].is_string() && tool["description"].is_string(),
                "{identity}: {tool}"
            );
        }

        let described = mcp_request(
            &socket,
            &json!({ "tool": "help", "identity": identity, "args": { "tool": "html_render" } }),
        )
        .await;
        let ran = mcp_request(
            &socket,
            &json!({
                "tool": "execute",
                "identity": identity,
                "args": { "code": "return await patterm.template_list({})" }
            }),
        )
        .await;
        let called = mcp_request(
            &socket,
            &json!({
                "tool": "template_get",
                "identity": identity,
                "args": { "name": "status-cards/verdict" }
            }),
        )
        .await;
        if allowed {
            assert_eq!(
                described["result"]["name"], "html_render",
                "{identity}: {described}"
            );
            assert!(
                ran["result"].to_string().contains("templates"),
                "{identity}: {ran}"
            );
            // A successful program reports each tool it used once.
            let twice = mcp_request(
                &socket,
                &json!({
                    "tool": "execute",
                    "identity": identity,
                    "args": { "code": "await patterm.template_list({}); await patterm.template_list({}); return 1" }
                }),
            )
            .await;
            assert_eq!(
                twice["result"]["calls"],
                json!([{ "server": "patterm", "tool": "template_list", "ok": true }]),
                "{identity}: {twice}"
            );
            assert!(
                !called.to_string().contains("not available to bots"),
                "{identity}: {called}"
            );
        } else {
            for reply in [&described, &called] {
                assert!(
                    reply.to_string().contains("not available to bots"),
                    "{identity}: {reply}"
                );
            }
            // A program never sees the tool on its namespace.
            assert_eq!(ran["result"]["ok"], false, "{identity}: {ran}");
            assert!(
                ran["result"]["error"]["message"].as_str().is_some_and(
                    |error| error.contains("Unknown Patterm tool patterm.template_list")
                ),
                "{identity}: {ran}"
            );
        }
    }

    for tool in figure_tools {
        let reply = mcp_request(
            &socket,
            &json!({ "tool": tool, "identity": "identity-bot", "args": {} }),
        )
        .await;
        assert!(
            reply["error"]
                .as_str()
                .is_some_and(|error| error.contains("not available to bots")),
            "{tool}: {reply}"
        );
    }
}

/// HTML figures and templates round-trip through the real MCP tools and
/// HTTP read/host routes, and the figures switch gates them.
#[tokio::test]
async fn html_figures_and_templates_round_trip() {
    let _figures_lock = FIGURES_SWITCH_LOCK.lock().await;
    let server = server(None).await;
    patterm_server::figures::enabled(&server.app.db)
        .await
        .expect("init figures switch");
    let fixture = tempfile::Builder::new()
        .prefix("patterm-html-figures-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    std::fs::create_dir_all(std::path::Path::new(&root).join("alpha")).expect("alpha dir");
    let socket = server._data.path().join("mcp.sock");
    run_sql(&server.app.db, &mcp_fixture(&root))
        .await
        .expect("fixture");
    let _mcp =
        patterm_server::mcp::McpSocket::start(&socket, server.app.0.clone()).expect("MCP socket");
    server
        .app
        .external
        .start(&server.app.0)
        .await
        .expect("external MCP");

    let html = "<!doctype html><html><body><h1 id=\"t\"></h1><script>document.getElementById('t').textContent = (window.patterm.data && window.patterm.data.title) || 'Direct';</script></body></html>";
    let schema = json!({
        "type": "object",
        "required": ["title"],
        "properties": { "title": { "type": "string" } }
    });
    let publish = |version: u32| {
        let html = html.to_owned();
        let schema = schema.clone();
        let socket = socket.clone();
        async move {
            mcp_request(
                &socket,
                &json!({
                    "tool": "template_publish",
                    "identity": "identity-orch",
                    "args": {
                        "name": "cards/verdict",
                        "description": format!("Verdict card v{version}"),
                        "html": html,
                        "schema": schema,
                        "example": { "title": format!("Example {version}") }
                    }
                }),
            )
            .await
        }
    };
    let first = publish(1).await;
    assert_eq!(first["result"]["version"], 1, "{first}");
    assert_eq!(first["result"]["unchanged"], false, "{first}");
    let same = publish(1).await;
    assert_eq!(same["result"]["version"], 1, "{same}");
    assert_eq!(same["result"]["unchanged"], true, "{same}");
    let second = publish(2).await;
    assert_eq!(second["result"]["version"], 2, "{second}");
    let listed = mcp_request(
        &socket,
        &json!({ "tool": "template_list", "identity": "identity-orch", "args": {} }),
    )
    .await;
    assert_eq!(listed["result"]["templates"][0]["name"], "cards/verdict");
    assert_eq!(listed["result"]["templates"][0]["version"], 2);
    assert_eq!(listed["result"]["templates"][0]["versions"], 2);
    let fetched = mcp_request(
        &socket,
        &json!({ "tool": "template_get", "identity": "identity-orch", "args": { "name": "cards/verdict", "version": 1 } }),
    )
    .await;
    assert_eq!(fetched["result"]["version"], 1);
    assert_eq!(fetched["result"]["example"]["title"], "Example 1");
    assert_eq!(fetched["result"]["schema"]["required"][0], "title");

    let template_figure = mcp_request(
        &socket,
        &json!({
            "tool": "html_render",
            "identity": "identity-orch",
            "args": {
                "id": "card_one",
                "title": "Verdict",
                "template": "cards/verdict",
                "version": 1,
                "data": { "title": "Green" }
            }
        }),
    )
    .await;
    assert_eq!(template_figure["result"]["ok"], true, "{template_figure}");
    assert_eq!(
        template_figure["result"]["ref"],
        "[patterm_figure:card_one]"
    );
    assert_eq!(template_figure["result"]["template"]["version"], 1);
    let template_sha = template_figure["result"]["sha256"]
        .as_str()
        .expect("template sha")
        .to_owned();
    assert_eq!(template_sha.len(), 64);

    let direct = mcp_request(
        &socket,
        &json!({
            "tool": "html_render",
            "identity": "identity-orch",
            "args": { "title": "Direct", "html": html }
        }),
    )
    .await;
    assert_eq!(direct["result"]["ok"], true, "{direct}");
    assert!(
        direct["result"]["sha256"]
            .as_str()
            .is_some_and(|sha| sha.len() == 64)
    );
    let direct_sha = direct["result"]["sha256"].as_str().unwrap().to_owned();

    let bad_data = mcp_request(
        &socket,
        &json!({
            "tool": "html_render",
            "identity": "identity-orch",
            "args": { "title": "Bad", "template": "cards/verdict", "data": { "title": 7 } }
        }),
    )
    .await;
    assert!(
        bad_data.to_string().contains("title") && bad_data.to_string().contains("not of type"),
        "schema mismatch is refused: {bad_data}"
    );

    let execute_code = format!(
        "return await patterm.html_render({{ title: \"Inside\", html: {} }});",
        serde_json::to_string(html).expect("html JSON")
    );
    let executed = mcp_request(
        &socket,
        &json!({
            "tool": "execute",
            "identity": "identity-orch",
            "args": { "code": execute_code }
        }),
    )
    .await;
    assert_eq!(executed["result"]["ok"], true, "{executed}");
    let run_figures = executed["result"]["figures"]
        .as_array()
        .expect("execute figures");
    assert_eq!(run_figures.len(), 1, "{executed}");
    let execute_sha = run_figures[0]["sha256"]
        .as_str()
        .expect("execute figure sha");
    let executed_stored = server
        .app
        .get(format!("/api/figures/{execute_sha}"))
        .header("host", HOST)
        .await;
    executed_stored.assert_ok();
    assert_eq!(
        executed_stored.json()["page"]["html"],
        html,
        "code-mode HTML figures are stored and readable"
    );

    let stored_template = server
        .app
        .get(format!("/api/figures/{template_sha}"))
        .header("host", HOST)
        .await;
    stored_template.assert_ok();
    let stored_template = stored_template.json();
    assert_eq!(stored_template["page"]["template"], "cards/verdict");
    assert_eq!(stored_template["page"]["data"]["title"], "Green");
    assert_eq!(stored_template["template"]["version"], 1);

    let template_doc = server
        .app
        .get(format!("/api/figures/{template_sha}/document"))
        .header("host", HOST)
        .await;
    template_doc.assert_ok();
    let template_doc = template_doc.json();
    assert_eq!(template_doc["title"], "Verdict");
    assert_eq!(template_doc["sourceHtml"], html);
    assert!(
        template_doc["html"]
            .as_str()
            .is_some_and(|body| body.contains("patterm-theme") && body.contains("\"Green\"")),
        "assembled HTML document includes theme, bootstrap, and template data: {template_doc}"
    );
    server
        .app
        .get(format!("/figures/{template_sha}"))
        .header("host", HOST)
        .await
        .assert_ok();
    server
        .app
        .get("/figure-host.js")
        .header("host", HOST)
        .await
        .assert_ok();

    let stored_direct = server
        .app
        .get(format!("/api/figures/{direct_sha}"))
        .header("host", HOST)
        .await;
    stored_direct.assert_ok();
    assert_eq!(stored_direct.json()["page"]["html"], html);
    server
        .app
        .get("/api/figures/not-a-hash")
        .header("host", HOST)
        .await
        .assert_status(404);

    let page = server
        .app
        .get("/api/figure-templates/page?name=cards%2Fverdict&version=1")
        .header("host", HOST)
        .await;
    page.assert_ok();
    let page = page.json();
    assert_eq!(page["html"], html);
    assert!(page["sha256"].as_str().is_some_and(|sha| sha.len() == 64));
    let history = server
        .app
        .get("/api/settings/figure-templates")
        .header("host", HOST)
        .await;
    history.assert_ok();
    let history = history.json();
    assert_eq!(history["versions"].as_array().map(Vec::len), Some(2));
    assert_eq!(history["versions"][0]["version"], 2);
    assert_eq!(history["versions"][0]["published_by"]["role"], "agent");
    assert_eq!(
        history["versions"][0]["published_by"]["name"],
        "Orchestrator"
    );
    let example = server
        .app
        .get("/api/figure-templates/example?name=cards%2Fverdict&version=1")
        .header("host", HOST)
        .await;
    example.assert_ok();
    let example = example.json();
    assert_eq!(example["name"], "cards/verdict");
    assert_eq!(example["version"], 1);
    assert_eq!(example["sourceHtml"], html);
    assert!(
        example["html"]
            .as_str()
            .is_some_and(|body| body.contains("Example 1") && body.contains("patterm-theme"))
    );
    assert!(
        example["sha256"]
            .as_str()
            .is_some_and(|sha| sha.len() == 64)
    );
    assert_eq!(example["data"]["title"], "Example 1");
    server
        .app
        .get("/api/figure-templates/example?name=cards%2Fverdict&version=99")
        .header("host", HOST)
        .await
        .assert_status(404);
    assert_eq!(
        mcp_request(
            &socket,
            &json!({ "tool": "template_list", "identity": "identity-orch", "args": {} }),
        )
        .await["result"]["templates"][0]["version"],
        2,
        "reading an example never changes saved template versions"
    );

    // Turning figures off hides and refuses their tools.
    server
        .app
        .put("/api/settings/figures")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "enabled": false }))
        .await
        .assert_ok();
    patterm_server::figures::enabled(&server.app.db)
        .await
        .expect("reload figures switch");
    for tool in ["html_render", "figure_render", "template_list"] {
        let reply = mcp_request(
            &socket,
            &json!({ "tool": tool, "identity": "identity-orch", "args": {} }),
        )
        .await;
        assert!(
            reply.to_string().contains("turned off in Patterm settings"),
            "{tool}: {reply}"
        );
    }
    server
        .app
        .put("/api/settings/figures")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "enabled": true }))
        .await
        .assert_ok();
}

/// An ended agent reads its linked imported history through the real MCP
/// tool, staying inside the process's project and session identity.
#[tokio::test]
async fn ended_agent_output_reads_scoped_history() {
    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-output-history-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(std::path::Path::new(&root).join(project))
            .expect("project directory");
    }
    run_sql(&server.app.db, &mcp_fixture(&root))
        .await
        .expect("fixture");
    // The session exists before the import with its exact native identity, so
    // the alpha transcript links canonically rather than by cwd.
    run_sql(
        &server.app.db,
        "update sessions set resume_id = 'aaaaaaaa-0000-4000-8000-000000000001'
         where id = 'session_child'",
    )
    .await
    .expect("session resume id");
    let home = std::path::Path::new(&root).join("home");
    copy_home(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp_home"),
        &home,
        &root,
    );
    let data_dir = server._data.path().to_path_buf();
    let running = server
        .app
        .history
        .start(
            &server.app,
            &data_dir,
            &patterm_server::history::HistoryHome::Isolated(home.clone()),
            false,
        )
        .await
        .expect("history");
    running
        .queue
        .run_now(patterm_server::history::Action::Import(Default::default()))
        .await
        .expect("import");
    run_sql(
        &server.app.db,
        "update processes set status = 'exited', exited_at = '2026-12-01T05:00:00.000Z',
           updated_at = '2026-12-01T05:00:00.000Z' where id = 'process_11';
         update sessions set exited_at = '2026-12-01T05:00:00.000Z' where id = 'session_child'",
    )
    .await
    .expect("exit child");

    let tools = server.app.mcp_tools.clone();
    let caller = patterm_server::mcp::Caller::resolve(&server.app.db, "identity-orch")
        .await
        .expect("caller");
    let caller = Arc::new(caller);

    let first = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2 }),
    )
    .await;
    let first_result = &first;
    assert!(first_result["conversation_id"].as_str().is_some());
    assert_eq!(first_result["sources"], json!(["history"]));
    assert_eq!(first_result["stale"], json!(false));
    let first_messages = first_result["messages"].as_array().expect("messages");
    assert_eq!(first_messages.len(), 2);
    assert_eq!(first_result["has_more"], json!(true));
    let cursor = first_result["next_before"]
        .as_str()
        .expect("next_before")
        .to_owned();
    assert_eq!(
        first_messages[0]["text"],
        json!("Also log each retry with the invoice number")
    );
    assert_eq!(
        first_messages[1]["text"],
        json!("Done: every retry now logs the invoice number and the attempt.")
    );

    let second = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2, "before": cursor }),
    )
    .await;
    let second_result = &second;
    let second_messages = second_result["messages"].as_array().expect("messages");
    assert_eq!(second_messages.len(), 2);
    assert_eq!(second_result["has_more"], json!(false));
    assert_eq!(
        second_messages[0]["text"],
        json!("Refactor the billing service so invoice retries back off")
    );
    assert_eq!(
        second_messages[1]["text"],
        json!(
            "I'll move the retry loop into the billing queue and add exponential backoff for failed invoices."
        )
    );

    let small = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 10, "max_bytes": 40 }),
    )
    .await;
    let small_messages = small["messages"].as_array().expect("messages");
    assert_eq!(small_messages.len(), 1);
    assert_eq!(small_messages[0]["truncated"], json!(true));
    let bytes: usize = small_messages
        .iter()
        .map(|message| {
            message["text"].as_str().unwrap_or_default().len()
                + message["title"].as_str().unwrap_or_default().len()
        })
        .sum();
    assert!(bytes <= 40, "{bytes} bytes in a 40-byte page");

    // A hibernated agent has no usable host window. Its imported archive is
    // read through the same scoped output path, without waking it.
    run_sql(
        &server.app.db,
        "update processes set status = 'running', exited_at = null,
           updated_at = '2026-12-01T05:00:00.000Z' where id = 'process_11';
         update sessions set exited_at = null,
           runtime_state = json_set(coalesce(runtime_state, '{}'),
             '$.hibernatedAt', '2026-12-02T00:00:00.000Z')
         where id = 'session_child'",
    )
    .await
    .expect("hibernated child");
    let hibernated = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2 }),
    )
    .await;
    assert_eq!(hibernated["sources"], json!(["archive"]));
    assert_eq!(hibernated["conversation_id"], json!(null));
    let hibernated_messages = hibernated["messages"].as_array().expect("messages");
    assert_eq!(hibernated_messages.len(), 2);
    assert_eq!(
        hibernated_messages[0]["text"],
        json!("Also log each retry with the invoice number")
    );
    assert_eq!(
        hibernated_messages[1]["text"],
        json!("Done: every retry now logs the invoice number and the attempt.")
    );
    let hibernated_cursor = hibernated["next_before"]
        .as_str()
        .expect("next_before")
        .to_owned();
    let older = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2, "before": hibernated_cursor }),
    )
    .await;
    let older_messages = older["messages"].as_array().expect("messages");
    assert_eq!(older_messages.len(), 2, "{older}");
    assert_eq!(
        older_messages[0]["text"],
        json!("Refactor the billing service so invoice retries back off")
    );
    assert_eq!(older["sources"], json!(["archive"]));

    // A native cursor from before hibernation cannot resume the archive.
    let native_cursor =
        BASE64URL.encode(r#"{"k":"live","b":"native-cursor","id":null}"#.as_bytes());
    let expired = call_conversation_output_result(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2, "before": native_cursor }),
    )
    .await
    .expect_err("a native cursor expired when the agent hibernated");
    assert!(
        expired.contains("cursor expired; read again without before"),
        "{expired}"
    );
    run_sql(
        &server.app.db,
        "update processes set status = 'exited', exited_at = '2026-12-01T05:00:00.000Z',
           updated_at = '2026-12-01T05:00:00.000Z' where id = 'process_11';
         update sessions set exited_at = '2026-12-01T05:00:00.000Z',
           runtime_state = json_remove(runtime_state, '$.hibernatedAt')
         where id = 'session_child'",
    )
    .await
    .expect("restore ended child");

    // A matching cwd is not a session identity, so this ended agent has no
    // history even though its cwd is the alpha project's.
    run_sql(
        &server.app.db,
        &format!(
            "insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, exited_at, created_at, updated_at)
               values ('process_14', 'project_alpha', null, 'agent', 'No history', 'exited', '{root}/alpha',
                 '2026-12-01T05:00:00.000Z', '2026-12-01T01:00:00.000Z', '2026-12-01T05:00:00.000Z');
             insert into sessions (id, project_id, process_id, harness, session_role, started_at, cwd, exited_at, display_name)
               values ('session_14', 'project_alpha', 'process_14', 'claude', 'orchestrator',
                 '2026-12-01T01:00:00.000Z', '{root}/alpha', '2026-12-01T05:00:00.000Z', 'No history')"
        ),
    )
    .await
    .expect("absent history process");
    let absent = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_14", "limit": 5 }),
    )
    .await;
    assert_eq!(absent["conversation_id"], json!(null));
    assert_eq!(absent["messages"], json!([]));
    assert_eq!(absent["sources"], json!([]));
    assert_eq!(absent["stale"], json!(true));

    // A conversation with the same provider and native ID in another project
    // is not a candidate for a process in this project.
    let beta = running
        .history
        .reader()
        .list(
            &patterm_history::ListQuery {
                project_id: Some("project_beta".to_owned()),
                provider: Some(patterm_history::Provider::Claude),
                ..patterm_history::ListQuery::default()
            },
            &[],
        )
        .await
        .expect("beta conversations")
        .conversations
        .into_iter()
        .next()
        .expect("beta conversation");
    let beta_native = beta.provider_conversation_id.expect("beta native id");
    run_sql(
        &server.app.db,
        &format!(
            "insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, exited_at, created_at, updated_at)
               values ('process_15', 'project_alpha', null, 'agent', 'Wrong project', 'exited', '{root}/alpha',
                 '2026-12-01T05:00:00.000Z', '2026-12-01T01:00:00.000Z', '2026-12-01T05:00:00.000Z');
             insert into sessions (id, project_id, process_id, harness, session_role, resume_id, started_at, cwd, exited_at, display_name)
               values ('session_15', 'project_alpha', 'process_15', 'claude', 'orchestrator', '{beta_native}',
                 '2026-12-01T01:00:00.000Z', '{root}/alpha', '2026-12-01T05:00:00.000Z', 'Wrong project')"
        ),
    )
    .await
    .expect("wrong-project process");
    let wrong = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_15", "limit": 5 }),
    )
    .await;
    assert_eq!(wrong["conversation_id"], json!(null));
    assert_eq!(wrong["messages"], json!([]));
    assert_eq!(wrong["sources"], json!([]));
    assert_eq!(wrong["stale"], json!(true));

    // The archive fallback keeps the same owner scope: a hibernated session
    // whose native ID belongs to another project reads no archive.
    run_sql(
        &server.app.db,
        "update processes set status = 'running', exited_at = null where id = 'process_15';
         update sessions set exited_at = null,
           runtime_state = json_set(coalesce(runtime_state, '{}'),
             '$.hibernatedAt', '2026-12-02T00:00:00.000Z')
         where id = 'session_15'",
    )
    .await
    .expect("hibernated wrong-project process");
    let wrong_hibernated = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_15", "limit": 5 }),
    )
    .await;
    assert_eq!(wrong_hibernated["conversation_id"], json!(null));
    assert_eq!(wrong_hibernated["messages"], json!([]));
    assert_eq!(wrong_hibernated["sources"], json!([]));
    run_sql(
        &server.app.db,
        "update processes set status = 'exited', exited_at = '2026-12-01T05:00:00.000Z'
           where id = 'process_15';
         update sessions set exited_at = '2026-12-01T05:00:00.000Z',
           runtime_state = json_remove(runtime_state, '$.hibernatedAt')
         where id = 'session_15'",
    )
    .await
    .expect("restore wrong-project process");

    // A relink between the first page and an older page must fail closed, not
    // read the other project's prose through the pinned conversation ID. Fill
    // the first history batch with 200 tool rows so the page and the
    // latest-answer scan cross into the older batch before the relink.
    let page = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2 }),
    )
    .await;
    let conversation_id = page["conversation_id"]
        .as_str()
        .expect("conversation id")
        .to_owned();
    let tools_fill: Vec<patterm_history::NewMessage> = (4..204)
        .map(|seq| patterm_history::NewMessage {
            id: format!("tool-message-{seq}"),
            seq,
            role: "assistant".to_owned(),
            kind: "tool_call".to_owned(),
            text: "tool output".to_owned(),
            tool_name: Some("Bash".to_owned()),
            tool_input_summary: Some("echo".to_owned()),
            tool_status: Some("completed".to_owned()),
            metadata: "{}".to_owned(),
            created_at: "2099-01-02T10:00:00.000Z".to_owned(),
            ..patterm_history::NewMessage::default()
        })
        .collect();
    running
        .history
        .writer()
        .append_messages(&conversation_id, &tools_fill)
        .await
        .expect("tool rows");
    let page = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2 }),
    )
    .await;
    assert_eq!(page["latest_answer"]["in_page"], json!(true));
    assert_eq!(page["has_more"], json!(true));
    assert_eq!(
        page["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .map(|message| message["text"].as_str().unwrap_or_default())
            .collect::<Vec<_>>(),
        vec![
            "Also log each retry with the invoice number",
            "Done: every retry now logs the invoice number and the attempt."
        ]
    );
    let cursor = page["next_before"]
        .as_str()
        .expect("next_before")
        .to_owned();
    {
        use sqlx::Connection as _;
        let mut history_db = sqlx::SqliteConnection::connect(&format!(
            "sqlite://{}",
            data_dir.join("history.db").display()
        ))
        .await
        .expect("history.db");
        sqlx::query("update conversations set project_id = 'project_beta' where id = ?")
            .bind(&conversation_id)
            .execute(&mut history_db)
            .await
            .expect("relink conversation");
        history_db.close().await.expect("close history.db");
    }
    let relinked = call_conversation_output_result(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "before": cursor }),
    )
    .await;
    assert!(
        relinked
            .as_ref()
            .err()
            .is_some_and(|error| error.contains("cursor expired")),
        "{relinked:?}"
    );

    // A batch-boundary archive cursor is anchored to its archive row. The
    // same archive continues; another project's transcript expires it.
    {
        use sqlx::Connection as _;
        let mut history_db = sqlx::SqliteConnection::connect(&format!(
            "sqlite://{}",
            data_dir.join("history.db").display()
        ))
        .await
        .expect("history.db");
        sqlx::query("update conversations set project_id = 'project_alpha' where id = ?")
            .bind(&conversation_id)
            .execute(&mut history_db)
            .await
            .expect("restore the alpha conversation");
        history_db.close().await.expect("close history.db");
    }
    run_sql(
        &server.app.db,
        &format!(
            "insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, exited_at, created_at, updated_at)
               values ('process_16', 'project_alpha', null, 'agent', 'Exact native', 'exited', '{root}/alpha',
                 '2026-12-01T05:00:00.000Z', '2026-12-01T01:00:00.000Z', '2026-12-01T05:00:00.000Z');
             insert into sessions (id, project_id, process_id, harness, session_role, resume_id, started_at, cwd, exited_at, display_name)
               values ('session_16', 'project_alpha', 'process_16', 'claude', 'orchestrator',
                 'aaaaaaaa-0000-4000-8000-000000000001', '2026-12-01T01:00:00.000Z',
                 '{root}/alpha', '2026-12-01T05:00:00.000Z', 'Exact native')"
        ),
    )
    .await
    .expect("second exact process");
    run_sql(
        &server.app.db,
        "update processes set status = 'running', exited_at = null
           where id in ('process_11', 'process_15', 'process_16');
         update sessions set exited_at = null,
           runtime_state = json_set(coalesce(runtime_state, '{}'),
             '$.hibernatedAt', '2026-12-02T00:00:00.000Z')
         where id in ('session_child', 'session_15', 'session_16')",
    )
    .await
    .expect("hibernated boundary processes");
    let boundary_page = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 80, "include": ["tools"] }),
    )
    .await;
    assert_eq!(boundary_page["sources"], json!(["archive"]));
    let boundary = boundary_page["next_before"]
        .as_str()
        .expect("a batch-boundary cursor")
        .to_owned();
    let continued = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_16", "limit": 5, "before": boundary }),
    )
    .await;
    assert_eq!(continued["sources"], json!(["archive"]));
    assert!(
        !continued["messages"]
            .as_array()
            .expect("messages")
            .is_empty()
    );
    let wrong_boundary = call_conversation_output_result(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_15", "limit": 5, "before": boundary }),
    )
    .await
    .expect_err("a cursor for another archive expires");
    assert!(
        wrong_boundary.contains("cursor expired; read again without before"),
        "{wrong_boundary}"
    );
    run_sql(
        &server.app.db,
        "update processes set status = 'exited', exited_at = '2026-12-01T05:00:00.000Z'
           where id in ('process_11', 'process_15', 'process_16');
         update sessions set exited_at = '2026-12-01T05:00:00.000Z',
           runtime_state = json_remove(runtime_state, '$.hibernatedAt')
         where id in ('session_child', 'session_15', 'session_16')",
    )
    .await
    .expect("restore boundary processes");

    running.stop().await;
}

/// A cwd-derived session mapping is not an exact native identity, so output
/// does not read the wrong thread through it.
#[tokio::test]
async fn output_requires_exact_native_not_cwd_session_link() {
    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-output-cwd-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(std::path::Path::new(&root).join(project))
            .expect("project directory");
    }
    run_sql(&server.app.db, &mcp_fixture(&root))
        .await
        .expect("fixture");
    // The session exists before the import but names a different native
    // thread, so the alpha transcript is linked to it only by cwd.
    run_sql(
        &server.app.db,
        "update sessions set resume_id = 'dddddddd-0000-4000-8000-000000000099'
         where id = 'session_child'",
    )
    .await
    .expect("wrong native id");
    let home = std::path::Path::new(&root).join("home");
    copy_home(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp_home"),
        &home,
        &root,
    );
    let data_dir = server._data.path().to_path_buf();
    let running = server
        .app
        .history
        .start(
            &server.app,
            &data_dir,
            &patterm_server::history::HistoryHome::Isolated(home.clone()),
            false,
        )
        .await
        .expect("history");
    running
        .queue
        .run_now(patterm_server::history::Action::Import(Default::default()))
        .await
        .expect("import");
    let alpha = running
        .history
        .reader()
        .list(
            &patterm_history::ListQuery {
                project_id: Some("project_alpha".to_owned()),
                provider: Some(patterm_history::Provider::Claude),
                limit: 100,
                ..patterm_history::ListQuery::default()
            },
            &[],
        )
        .await
        .expect("alpha conversations")
        .conversations
        .into_iter()
        .find(|conversation| {
            conversation.provider_conversation_id.as_deref()
                == Some("aaaaaaaa-0000-4000-8000-000000000001")
        })
        .expect("the alpha conversation");
    assert_eq!(alpha.session_id.as_deref(), Some("session_child"));
    assert_eq!(alpha.link_confidence, Some(0.9));
    assert_eq!(
        alpha.link_reason.as_deref(),
        Some("matched session cwd"),
        "the persisted mapping is cwd-derived, not native"
    );
    run_sql(
        &server.app.db,
        &"update processes set status = 'exited', exited_at = '2026-12-01T05:00:00.000Z',
           updated_at = '2026-12-01T05:00:00.000Z' where id = 'process_11';
         update sessions set exited_at = '2026-12-01T05:00:00.000Z' where id = 'session_child';
         insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, exited_at, created_at, updated_at)
           values ('process_16', 'project_alpha', null, 'agent', 'Exact native', 'exited', '<root>/alpha',
             '2026-12-01T05:00:00.000Z', '2026-12-01T01:00:00.000Z', '2026-12-01T05:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, resume_id, started_at, cwd, exited_at, display_name)
           values ('session_16', 'project_alpha', 'process_16', 'claude', 'orchestrator',
             'aaaaaaaa-0000-4000-8000-000000000001', '2026-12-01T01:00:00.000Z',
             '<root>/alpha', '2026-12-01T05:00:00.000Z', 'Exact native')"
            .replace("<root>", &root),
    )
    .await
    .expect("exit and add exact process");

    let tools = server.app.mcp_tools.clone();
    let caller = patterm_server::mcp::Caller::resolve(&server.app.db, "identity-orch")
        .await
        .expect("caller");
    let caller = Arc::new(caller);

    let cwd_mapped = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 5 }),
    )
    .await;
    assert_eq!(cwd_mapped["conversation_id"], json!(null));
    assert_eq!(cwd_mapped["messages"], json!([]));
    assert_eq!(cwd_mapped["stale"], json!(true));

    let exact = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_16", "limit": 5 }),
    )
    .await;
    assert!(exact["conversation_id"].as_str().is_some());
    assert_eq!(exact["sources"], json!(["history"]));
    assert!(!exact["messages"].as_array().expect("messages").is_empty());

    running.stop().await;
}

/// Imported conversations resume only inside the project they were linked
/// to, through the action and the typed route, and an invalid context is
/// refused before an agent starts.
#[tokio::test]
async fn imported_conversations_resume_in_their_project_only() {
    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-history-resume-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(std::path::Path::new(&root).join(project))
            .expect("project directory");
    }
    run_sql(&server.app.db, &mcp_fixture(&root))
        .await
        .expect("fixture");
    let home = std::path::Path::new(&root).join("home");
    copy_home(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp_home"),
        &home,
        &root,
    );
    let data_dir = server._data.path().to_path_buf();
    let running = server
        .app
        .history
        .start(
            &server.app,
            &data_dir,
            &patterm_server::history::HistoryHome::Isolated(home.clone()),
            false,
        )
        .await
        .expect("history");
    running
        .queue
        .run_now(patterm_server::history::Action::Import(Default::default()))
        .await
        .expect("import");
    let alpha = running
        .history
        .reader()
        .list(
            &patterm_history::ListQuery {
                project_id: Some("project_alpha".to_owned()),
                ..patterm_history::ListQuery::default()
            },
            &[],
        )
        .await
        .expect("alpha conversations");
    let alpha = alpha
        .conversations
        .iter()
        .find(|conversation| conversation.provider == "claude")
        .expect("the alpha transcript");
    let beta = running
        .history
        .reader()
        .list(
            &patterm_history::ListQuery {
                project_id: Some("project_beta".to_owned()),
                ..patterm_history::ListQuery::default()
            },
            &[],
        )
        .await
        .expect("beta conversations");
    let beta = beta
        .conversations
        .iter()
        .find(|conversation| conversation.provider == "claude")
        .expect("the beta transcript");

    let outside = patterm_server::agents::resume::resume(
        &server.app,
        patterm_server::agents::resume::Conversation {
            conversation_id: alpha.id.clone(),
            project_id: "project_beta".to_owned(),
            actor_id: None,
            parent_process_id: None,
            name: None,
            initial_prompt: None,
            replace_process_id: None,
        },
    )
    .await
    .expect_err("a conversation outside the project is refused");
    assert!(
        outside
            .to_string()
            .contains("conversation is outside the current caller project"),
        "{outside}"
    );

    let unknown = patterm_server::agents::resume::resume(
        &server.app,
        patterm_server::agents::resume::Conversation {
            conversation_id: "conversation_missing".to_owned(),
            project_id: "project_alpha".to_owned(),
            actor_id: None,
            parent_process_id: None,
            name: None,
            initial_prompt: None,
            replace_process_id: None,
        },
    )
    .await
    .expect_err("an unknown conversation is refused");
    assert!(
        unknown
            .to_string()
            .contains("unknown conversation: conversation_missing"),
        "{unknown}"
    );

    let reply = server
        .app
        .post("/api/history/resume")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({
            "conversation_id": "conversation_missing",
            "project_id": "project_alpha"
        }))
        .await;
    reply
        .assert_status(409)
        .assert_exact_json(json!({ "message": "unknown conversation: conversation_missing" }));

    // The linked conversation reaches the launch, which this test server
    // cannot start; the invalid replacement stays open.
    let reply = server
        .app
        .post("/api/history/resume")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({
            "conversation_id": beta.id,
            "project_id": "project_beta",
            "replace_process_id": "process_10"
        }))
        .await;
    let body: serde_json::Value = reply.assert_status(422).json();
    assert_eq!(body["message"], json!("harness not available: claude"));

    // An agent resumes only a conversation linked to its own project.
    let tools = server.app.mcp_tools.clone();
    let tool = tools.get("spawn_agent").expect("spawn_agent");
    let caller = patterm_server::mcp::Caller::resolve(&server.app.db, "identity-orch")
        .await
        .expect("caller");
    let call = patterm_server::mcp::Call {
        app: server.app.0.clone(),
        caller: std::sync::Arc::new(caller),
        tools: tools.clone(),
    };
    let error = tool
        .run(call, json!({ "conversation_id": beta.id }))
        .await
        .expect_err("a conversation outside the caller project is refused");
    assert!(
        error
            .to_string()
            .contains("conversation is outside the current caller project"),
        "{error}"
    );
    running.stop().await;
}

#[tokio::test]
async fn a_settled_turn_flushes_its_provider_into_history() {
    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-history-checkpoint-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(std::path::Path::new(&root).join(project))
            .expect("project directory");
    }
    run_sql(&server.app.db, &mcp_fixture(&root))
        .await
        .expect("fixture");
    let home = std::path::Path::new(&root).join("home");
    let projects = home.join(".claude/projects/-fixture-alpha");
    std::fs::create_dir_all(&projects).expect("transcript directory");
    let session = "cccccccc-0000-4000-8000-000000000004";
    std::fs::write(
        projects.join(format!("{session}.jsonl")),
        format!(
            r#"{{"sessionId":"{session}","cwd":"{root}/alpha","version":"2.1.0","type":"user","uuid":"c1","timestamp":"2099-01-03T12:00:00.000Z","message":{{"role":"user","content":"Checkpoint this turn"}}}}
{{"sessionId":"{session}","cwd":"{root}/alpha","version":"2.1.0","type":"assistant","uuid":"c2","parentUuid":"c1","timestamp":"2099-01-03T12:01:00.000Z","message":{{"id":"msg_c2","role":"assistant","model":"claude-opus-5-5","content":[{{"type":"text","text":"It is checkpointed."}}],"usage":{{"input_tokens":2,"output_tokens":3}}}}}}
"#
        ),
    )
    .expect("transcript");
    let data_dir = server._data.path().to_path_buf();
    let running = server
        .app
        .history
        .start(
            &server.app,
            &data_dir,
            &patterm_server::history::HistoryHome::Isolated(home.clone()),
            false,
        )
        .await
        .expect("history");
    // The watcher's debounce keeps the turn out of history on its own.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let before = running
        .history
        .reader()
        .list(&patterm_history::ListQuery::default(), &[])
        .await
        .expect("conversations");
    assert!(
        before.conversations.is_empty(),
        "nothing imported before the checkpoint"
    );
    patterm_server::events::dispatch(
        &server.app,
        patterm_server::events::ActivityChanged {
            process_id: "process_11".to_owned(),
            previous: "working".to_owned(),
            activity: "idle".to_owned(),
            snapshot: false,
            preserve_attention: false,
        },
    )
    .await;
    let mut imported = false;
    for _ in 0..100 {
        let list = running
            .history
            .reader()
            .list(&patterm_history::ListQuery::default(), &[])
            .await
            .expect("conversations");
        if !list.conversations.is_empty() {
            imported = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(imported, "a settled turn should flush its provider");
    running.stop().await;
}

/// A relayed resumable history read terminates at the receiving owner's own
/// history handler, even with a bilateral link that the old fallback would
/// have used to relay it onward. The owner path stays local.
#[tokio::test]
async fn a_relayed_history_request_terminates_at_the_receiving_router() {
    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-paired-history-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(std::path::Path::new(&root).join(project))
            .expect("project directory");
    }
    run_sql(&server.app.db, &mcp_fixture(&root))
        .await
        .expect("fixture");
    // Both hosts keep the link. Without the Relayed guard the receiving host
    // would pick this peer for the unqualified resumable read.
    run_sql(
        &server.app.db,
        "insert into paired_hosts
           (host_id, name, url, credential, show_agents, created_at, updated_at)
         values
           ('host_a', 'workstation', 'http://127.0.0.1:9', x'00', 1,
            '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into project_links
           (host_id, project_id, remote_project_id, remote_project_name, created_at)
         values
           ('host_a', 'project_alpha', 'project_local', 'Local', '2026-12-01T00:00:00.000Z');",
    )
    .await
    .expect("linked state");
    let home = std::path::Path::new(&root).join("home");
    copy_home(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp_home"),
        &home,
        &root,
    );
    // One pasted image, so the media list and bytes round trip through the
    // receiving handlers.
    {
        use std::io::Write as _;
        let transcript =
            home.join(".claude/projects/-fixture-alpha/aaaaaaaa-0000-4000-8000-000000000001.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .expect("alpha transcript");
        writeln!(
            file,
            r#"{{"sessionId":"aaaaaaaa-0000-4000-8000-000000000001","cwd":"{root}/alpha","version":"2.1.0","gitBranch":"main","userType":"external","type":"user","uuid":"a5","parentUuid":"a4","promptId":"p2","timestamp":"2099-01-03T09:04:00.000Z","message":{{"role":"user","content":[{{"type":"text","text":"Here is the screenshot"}},{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="}}}}]}}}}"#
        )
        .expect("append image");
    }
    let data_dir = server._data.path().to_path_buf();
    let running = server
        .app
        .history
        .start(
            &server.app,
            &data_dir,
            &patterm_server::history::HistoryHome::Isolated(home.clone()),
            false,
        )
        .await
        .expect("history");
    running
        .queue
        .run_now(patterm_server::history::Action::Import(Default::default()))
        .await
        .expect("import");
    let routes = server.app.clone().into_router();
    patterm_server::relay::start(&server.app.peers, server.app.sockets.clone(), routes);
    let caller = patterm_server::pairing::PeerCaller {
        host_id: "host_a".to_owned(),
        name: "workstation".to_owned(),
        generation: 1,
    };
    let list = patterm_server::relay::serve::api(
        &server.app,
        &caller,
        json!({
            "method": "GET",
            "path": "/api/projects/project_alpha/history",
            "query": { "provider": "codex", "resumable": "true", "limit": "30", "offset": "0" }
        }),
    )
    .await
    .expect("the receiving local list runs");
    assert!(
        list["conversations"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "{list}"
    );
    let search = patterm_server::relay::serve::api(
        &server.app,
        &caller,
        json!({
            "method": "GET",
            "path": "/api/projects/project_alpha/history/search",
            "query": { "query": "invoices", "provider": "codex", "resumable": "true", "limit": "30" }
        }),
    )
    .await
    .expect("the receiving local search runs");
    assert!(search["conversations"].is_array(), "{search}");
    let families = patterm_server::relay::serve::api(
        &server.app,
        &caller,
        json!({
            "method": "GET",
            "path": "/api/projects/project_alpha/history/families",
            "query": { "provider": "codex", "limit": "40", "offset": "0" }
        }),
    )
    .await
    .expect("the receiving local families run");
    assert!(
        families["conversations"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "{families}"
    );
    let conversation_id = list["conversations"][0]["id"]
        .as_str()
        .expect("a conversation id");
    let conversation = patterm_server::relay::serve::api(
        &server.app,
        &caller,
        json!({
            "method": "GET",
            "path": format!("/api/history/conversations/{conversation_id}"),
            "query": { "limit": "20", "offset": "0" }
        }),
    )
    .await
    .expect("the receiving local conversation runs");
    assert_eq!(conversation["conversation"]["id"], conversation_id);
    assert!(conversation["messages"].is_array(), "{conversation}");
    let media = patterm_server::relay::serve::api(
        &server.app,
        &caller,
        json!({
            "method": "GET",
            "path": "/api/projects/project_alpha/media",
            "query": { "limit": "48", "offset": "0" }
        }),
    )
    .await
    .expect("the receiving local media list runs");
    assert!(
        !media["items"].as_array().expect("media items").is_empty(),
        "{media}"
    );
    let media_hash = media["items"][0]["sha256"].as_str().expect("a media hash");
    let media_data = patterm_server::relay::serve::api(
        &server.app,
        &caller,
        json!({
            "method": "GET",
            "path": format!("/api/projects/project_alpha/media/{media_hash}")
        }),
    )
    .await
    .expect("the receiving local media bytes run");
    assert_eq!(media_data["mime"], "image/png");
    assert!(!media_data["data"].as_str().unwrap_or_default().is_empty());
    let anchor = conversation["messages"][0]["id"]
        .as_str()
        .expect("a message id");
    let anchored = patterm_server::relay::serve::api(
        &server.app,
        &caller,
        json!({
            "method": "GET",
            "path": format!("/api/history/conversations/{conversation_id}"),
            "query": { "anchor_message_id": anchor, "limit": "20", "offset": "0" }
        }),
    )
    .await
    .expect("the receiving anchored conversation runs");
    assert!(
        anchored["messages"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"] == anchor)),
        "{anchored}"
    );
    // An ordinary owner request has no Relayed marker and still reaches the
    // same local handler.
    let owner: serde_json::Value = server
        .app
        .get("/api/projects/project_alpha/history?resumable=true&limit=30")
        .header("host", HOST)
        .await
        .assert_ok()
        .json();
    assert!(
        owner["conversations"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "{owner}"
    );
    running.stop().await;
}

#[tokio::test]
async fn presence_tracks_the_socket_while_ordered_work_drains() {
    let started = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let mut operations = Operations::default();
    patterm_server::push::presence::register(&mut operations);
    operations.add("hold", Lane::Ordered, Access::Any, {
        let started = started.clone();
        let release = release.clone();
        move |_: Caller, _: serde_json::Value| {
            let started = started.clone();
            let release = release.clone();
            async move {
                started.notify_one();
                release.notified().await;
                Ok(())
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let origin = format!("http://127.0.0.1:{port}");
    let server = server_with(port, None, Some(operations)).await;
    let presence = &server.app.presence;
    let sockets = &server.app.sockets;
    let router = server.app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    let mut client = Client::connect(port, Some(&origin)).await.expect("client");
    const PRESENCE: &str = "patterm:presence:update";
    let state = |focused| json!({ "visible": true, "focused": focused });
    assert_eq!(
        client.call(PRESENCE, state(true)).await["result"]["ok"],
        true
    );
    assert!(presence.present(sockets));

    client.send("hold", json!({})).await;
    started.notified().await;
    let blur = client.send(PRESENCE, state(false)).await;
    assert_eq!(ids(&client.replies(1).await), [blur]);
    assert!(!presence.present(sockets));
    assert_eq!(
        client.call(PRESENCE, state(true)).await["result"]["ok"],
        true
    );

    use futures_util::SinkExt as _;
    client
        .stream
        .send(Message::Close(None))
        .await
        .expect("close");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while presence.present(sockets) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("presence ends before the ordered request");
    release.notify_one();
}

#[tokio::test]
async fn push_subscriptions_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let get = |path| app.get(path).header("host", HOST);
    let key: serde_json::Value = get("/api/push/key").await.assert_ok().json();
    let reread: serde_json::Value = get("/api/push/key").await.assert_ok().json();
    assert_eq!(reread, key);

    let endpoint = "https://fcm.googleapis.com/push-fixture";
    let auth = "BTBZMqHH6r4Tts7J_aSIgg";
    let subscribe = |endpoint, label| {
        app.post("/api/push/subscriptions")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(json!({
                "endpoint": endpoint,
                "keys": { "p256dh": key["publicKey"], "auth": auth },
                "label": label
            }))
    };
    subscribe("https://example.test/push-fixture", "Invalid")
        .await
        .assert_status(422);
    let first: serde_json::Value = subscribe(endpoint, "Browser").await.assert_ok().json();
    let replacement: serde_json::Value = subscribe(endpoint, "Renamed browser")
        .await
        .assert_ok()
        .json();
    assert_eq!(replacement["id"], first["id"]);
    assert_eq!(replacement["created_at"], first["created_at"]);
    assert_eq!(replacement["label"], "Renamed browser");
    let listed: serde_json::Value = get("/api/push/subscriptions").await.assert_ok().json();
    assert_eq!(listed, json!([replacement]));

    let id = first["id"].as_str().expect("subscription ID");
    {
        let sealed: Vec<u8> =
            sqlx::query_scalar("select auth from push_subscriptions where id = ?")
                .bind(id)
                .fetch_one(app.db.read())
                .await
                .expect("stored subscription");
        assert_ne!(sealed, auth.as_bytes());
        assert_eq!(
            app.secrets
                .vault()
                .open_field("push_subscriptions", id, "auth", &sealed)
                .expect("open fixture auth"),
            auth
        );
    }

    for removed in [true, false] {
        app.delete("/api/push/subscriptions")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(json!({ "endpoint": id }))
            .await
            .assert_ok()
            .assert_json_path("removed", removed);
    }
}

/// Notifications round-trip as the client reads them: an agent's
/// `notify_user` raises one, the unread state and history show it, reading
/// clears it, and a root agent's close request is answered over HTTP. Until
/// the Integrated session service delivers agent messages, a child's request
/// to its parent fails rather than claim a delivery.
#[tokio::test]
async fn notifications_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let root = server._data.path().join("fixture");
    let root = root.to_str().expect("UTF-8 path").to_owned();
    let socket = server._data.path().join("mcp.sock");
    run_sql(&app.db, &mcp_fixture(&root))
        .await
        .expect("fixture");
    let mcp = patterm_server::mcp::McpSocket::start(&socket, app.0.clone()).expect("MCP socket");
    let call = |identity: &str, tool: &str, args: serde_json::Value| {
        let request = json!({ "tool": tool, "identity": identity, "args": args });
        let socket = socket.clone();
        async move { mcp_request(&socket, &request).await }
    };
    let get = |path: &str| app.get(path).header("host", HOST);
    let post = |path: &str, body: serde_json::Value| {
        app.post(path)
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };

    let raised = call(
        "identity-orch",
        "notify_user",
        json!({ "title": "Need a decision", "message": "Pick **one** database" }),
    )
    .await;
    assert_eq!(raised["result"]["status"], "raised", "{raised}");
    let id = raised["result"]["notification_id"]
        .as_str()
        .expect("notification_id")
        .to_owned();

    let state: serde_json::Value = get("/api/notifications/state").await.assert_ok().json();
    assert_eq!(
        state,
        json!({ "unread": [{
            "process_id": "process_10", "project_id": "project_alpha", "count": 1,
            "urgency": "normal", "snoozed": false, "preview": "Pick one database"
        }] })
    );
    let page: serde_json::Value = get("/api/notifications?project_id=project_alpha&limit=10")
        .await
        .assert_ok()
        .json();
    assert_eq!(page["total"], 1);
    assert_eq!(page["next_cursor"], serde_json::Value::Null);
    let record = &page["items"][0];
    assert_eq!(record["id"], id.as_str());
    assert_eq!(record["source"], "mcp");
    assert_eq!(record["kind"], "attention");
    assert_eq!(record["delivery"], "all");
    assert_eq!(record["audience"], "user");
    assert_eq!(record["body"], "Pick one database");
    assert_eq!(record["url"], "/projects/project_alpha/agents/session_orch");
    assert_eq!(record["process_name"], "Orchestrator");

    // An ID selected alongside a process wins, as the base selection rules
    // say: the second notice stays unread.
    let other = call(
        "identity-orch",
        "notify_user",
        json!({ "title": "Another decision" }),
    )
    .await;
    assert_eq!(other["result"]["status"], "raised", "{other}");

    // A child's request goes to its parent, whose host isn't running here.
    let routed = call("identity-child", "notify_user", json!({ "title": "Stuck" })).await;
    assert_eq!(
        routed,
        json!({ "error": "process process_10 is not a running Integrated agent" })
    );
    // So is a message to it; the scope and parent checks are in the goldens.
    let sent = call(
        "identity-child",
        "send_message",
        json!({ "target_process_id": "parent", "message": "Progress." }),
    )
    .await;
    assert_eq!(
        sent,
        json!({ "error": "process process_10 is not a running Integrated agent" })
    );

    post("/api/notifications/read", json!({ "ids": vec!["x"; 201] }))
        .await
        .assert_status(422);
    post(
        "/api/notifications/read",
        json!({ "ids": [id], "process_id": "process_10" }),
    )
    .await
    .assert_ok()
    .assert_json_path("updated", 1);
    let state: serde_json::Value = get("/api/notifications/state").await.assert_ok().json();
    assert_eq!(state["unread"][0]["count"], 1, "{state}");
    post(
        "/api/notifications/read",
        json!({ "process_id": "process_10" }),
    )
    .await
    .assert_ok()
    .assert_json_path("updated", 1);
    let state: serde_json::Value = get("/api/notifications/state").await.assert_ok().json();
    assert_eq!(state, json!({ "unread": [] }));
    post(
        "/api/notifications/resolve",
        json!({ "ids": [id], "process_id": "process_10" }),
    )
    .await
    .assert_ok()
    .assert_json_path("updated", 1);
    post(
        "/api/notifications/resolve",
        json!({ "process_id": "process_10" }),
    )
    .await
    .assert_ok()
    .assert_json_path("updated", 1);
    get("/api/notifications?include_resolved=true")
        .await
        .assert_ok()
        .assert_json_path("total", 2);
    get("/api/notifications")
        .await
        .assert_ok()
        .assert_json_path("total", 0);

    let requested = call(
        "identity-orch",
        "request_close",
        json!({ "summary": "Done: the migration is merged." }),
    )
    .await;
    assert_eq!(requested, json!({ "result": { "status": "requested" } }));
    post(
        "/api/processes/process_10/close-request",
        json!({ "decision": "keep_open" }),
    )
    .await
    .assert_ok()
    .assert_json_path("kept_open", true);
    post(
        "/api/processes/process_10/close-request",
        json!({ "decision": "close" }),
    )
    .await
    .assert_status(422);

    // A turn: work after idle starts it, and idle ends it with a notice,
    // or with the close request the agent made meanwhile.
    let activity = |previous: &'static str, activity: &'static str| async move {
        patterm_server::events::dispatch(
            app,
            patterm_server::events::ActivityChanged {
                process_id: "process_10".to_owned(),
                previous: previous.to_owned(),
                activity: activity.to_owned(),
                snapshot: false,
                preserve_attention: false,
            },
        )
        .await;
    };
    activity("idle", "working").await;
    let status = call("identity-orch", "get_project_status", json!({})).await;
    let me = status["result"]["processes"]
        .as_array()
        .expect("processes")
        .iter()
        .find(|process| process["process_id"] == "process_10")
        .expect("orchestrator");
    assert!(me["turn_started_at"].is_string(), "{status}");
    activity("working", "idle").await;
    let page: serde_json::Value = get("/api/notifications?process_id=process_10")
        .await
        .assert_ok()
        .json();
    assert_eq!(page["items"][0]["kind"], "turn_finished", "{page}");
    assert_eq!(page["items"][0]["body"], "Finished its turn");

    activity("idle", "working").await;
    call(
        "identity-orch",
        "request_close",
        json!({ "summary": "All done." }),
    )
    .await;
    activity("working", "idle").await;
    let page: serde_json::Value = get("/api/notifications?process_id=process_10")
        .await
        .assert_ok()
        .json();
    assert_eq!(page["items"][0]["title"], "Ready to close", "{page}");
    let workbench: serde_json::Value = get("/api/workbench").await.assert_ok().json();
    let alpha = workbench["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .find(|project| project["project"]["id"] == "project_alpha")
        .expect("Alpha");
    let sessions = alpha["projectSessions"].as_array().expect("sessions");
    let orch = sessions
        .iter()
        .find(|session| session["id"] == "session_orch")
        .expect("orchestrator");
    assert_eq!(orch["closeRequest"]["summary"], "All done.");
    assert_eq!(orch["processId"], "process_10");
    assert_eq!(orch["activity"], "idle");
    let child = sessions
        .iter()
        .find(|session| session["id"] == "session_child")
        .expect("child");
    assert_eq!(child["parentId"], "session_orch");
    assert_eq!(child["parentProcessId"], "process_10");

    // Launches are checked before any harness starts.
    for (body, message) in [
        (
            json!({ "project_id": "project_alpha" }),
            "harness or preset is required",
        ),
        (
            json!({ "harness": "codex", "project_id": "project_alpha", "preset": "  " }),
            "preset must not be blank",
        ),
        (
            json!({ "harness": "codex", "project_id": "project_missing" }),
            "unknown project: project_missing",
        ),
        (
            json!({ "harness": "codex", "project_id": "project_alpha", "worktree_id": "worktree_none" }),
            "unknown worktree: worktree_none",
        ),
    ] {
        post("/api/agents", body)
            .await
            .assert_status(422)
            .assert_json_path("message", message);
    }
    post(
        "/api/agents",
        json!({ "harness": "nope", "project_id": "project_alpha" }),
    )
    .await
    .assert_status(422);
    let started =
        patterm_server::agents::new_session::new_session(app, "process_12", "project_alpha").await;
    let error = started.err().map(|error| error.to_string());
    assert_eq!(
        error.as_deref(),
        Some("unknown Integrated agent: process_12")
    );
    mcp.stop();
}

fn git(dir: &str, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?}");
}

#[tokio::test]
async fn worktrees_diffs_timers_and_uploads_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let folders = tempfile::tempdir().expect("folders");
    let repo = folders.path().join("repo");
    let repo = repo.to_str().expect("UTF-8").to_owned();
    std::fs::create_dir(&repo).expect("repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(format!("{repo}/a.txt"), "one\n").expect("a.txt");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);

    let get = |path: String| app.get(path).header("host", HOST);
    let send = |method: &str, path: String, body: serde_json::Value| {
        let request = match method {
            "POST" => app.post(path),
            _ => app.delete(path),
        };
        request
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };
    let project: serde_json::Value = send("POST", "/api/projects".into(), json!({ "path": repo }))
        .await
        .assert_ok()
        .json();
    let project = project["project"]["id"].as_str().expect("id").to_owned();

    // A new worktree gets a branch and directory from its name.
    let created: serde_json::Value = send(
        "POST",
        format!("/api/projects/{project}/worktrees"),
        json!({ "name": "Feature One" }),
    )
    .await
    .assert_ok()
    .json();
    let worktree = created["worktree"]["id"].as_str().expect("id").to_owned();
    let path = format!("{repo}/.worktrees/feature-one");
    assert_eq!(
        created,
        json!({ "worktree": {
            "id": worktree, "repoPath": repo, "worktreePath": path, "branch": "patterm/feature-one"
        } })
    );
    send(
        "POST",
        format!("/api/projects/{project}/worktrees"),
        json!({ "name": "Feature One" }),
    )
    .await
    .assert_status(422)
    .assert_exact_json(json!({ "message": format!("worktree path already exists: {path}") }));

    // Its changes since it split from main, and one file's contents.
    std::fs::write(format!("{path}/b.txt"), "two\n").expect("b.txt");
    let diff: serde_json::Value = get(format!("/api/worktrees/{worktree}/diff"))
        .await
        .assert_ok()
        .json();
    assert_eq!(diff["scope"], "branch");
    assert_eq!(diff["files"][0]["path"], "b.txt");
    assert_eq!(diff["files"][0]["status"], "added");
    assert_eq!(diff["files"][0]["untracked"], true);
    let file: serde_json::Value = get(format!("/api/worktrees/{worktree}/diff/file?path=b.txt"))
        .await
        .assert_ok()
        .json();
    assert_eq!(file["oldContents"], serde_json::Value::Null);
    assert_eq!(file["newContents"], "two\n");
    get(format!("/api/worktrees/{worktree}/diff/file?path=../a.txt"))
        .await
        .assert_status(422);

    // Linking the main checkout registers it; linking it again returns it.
    let linked: serde_json::Value = send(
        "POST",
        format!("/api/projects/{project}/worktrees/link"),
        json!({ "worktree_path": repo }),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(linked["worktree"]["branch"], "main");
    send(
        "POST",
        format!("/api/projects/{project}/worktrees/link"),
        json!({ "worktree_path": format!("{repo}/") }),
    )
    .await
    .assert_ok()
    .assert_json_path(
        "worktree.id",
        linked["worktree"]["id"].as_str().expect("id"),
    );
    let listed: serde_json::Value = get(format!("/api/projects/{project}/worktrees"))
        .await
        .assert_ok()
        .json();
    assert_eq!(listed["worktrees"].as_array().map(Vec::len), Some(2));

    // One whose directory is gone isn't listed until it's back, unless its
    // repository is missing too, as on a drive that isn't mounted. The main
    // checkout is its own repository, so it goes either way.
    let away = folders.path().join("away");
    let main = linked["worktree"]["id"].as_str().expect("id");
    for (from, shown) in [(&path, main), (&repo, worktree.as_str())] {
        std::fs::rename(from, &away).expect("move away");
        let listed: serde_json::Value = get(format!("/api/projects/{project}/worktrees"))
            .await
            .assert_ok()
            .json();
        let ids: Vec<_> = listed["worktrees"]
            .as_array()
            .expect("worktrees")
            .iter()
            .map(|row| &row["id"])
            .collect();
        assert_eq!(ids, [shown]);
        std::fs::rename(&away, from).expect("move back");
    }

    // Abandoning forgets the registration; the directory and branch stay.
    send("DELETE", format!("/api/worktrees/{worktree}"), json!({}))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "worktree_id": worktree, "abandoned": true, "deleted": false }));
    assert!(std::path::Path::new(&format!("{path}/b.txt")).exists());
    git(
        &repo,
        &["rev-parse", "--verify", "-q", "patterm/feature-one"],
    );
    get(format!("/api/worktrees/{worktree}/diff"))
        .await
        .assert_status(404);

    // An agent that abandons one deletes the directory too, unless work
    // would be lost or something still runs there. A refusal changes nothing.
    let linked_again: serde_json::Value = send(
        "POST",
        format!("/api/projects/{project}/worktrees/link"),
        json!({ "worktree_path": path }),
    )
    .await
    .json();
    let worktree = linked_again["worktree"]["id"].as_str().expect("id");
    let remove = async || {
        let actor = patterm_server::timeline::Actor::user();
        patterm_server::worktrees::remove(app, worktree, &actor)
            .await
            .map(|removed| removed.deleted)
            .map_err(|error| error.to_string())
    };
    let refused = remove().await.expect_err("untracked file");
    assert!(refused.contains("untracked"), "{refused}");
    git(&path, &["add", "b.txt"]);
    git(&path, &["checkout", "-q", "--detach"]);
    git(&path, &["commit", "-qm", "two"]);
    std::fs::write(format!("{path}/b.txt"), "stashed\n").expect("write");
    git(&path, &["stash", "-q"]);
    let refused = remove().await.expect_err("a commit only a stash has");
    assert!(refused.contains("any branch"), "{refused}");
    git(&path, &["checkout", "-q", "-B", "patterm/feature-one"]);
    for flag in ["assume-unchanged", "skip-worktree"] {
        git(&path, &["update-index", &format!("--{flag}"), "b.txt"]);
        let refused = remove().await.expect_err(flag);
        assert!(refused.contains("b.txt"), "{refused}");
        git(&path, &["update-index", &format!("--no-{flag}"), "b.txt"]);
    }
    let mut running = std::process::Command::new("sleep")
        .arg("60")
        .current_dir(&path)
        .spawn()
        .expect("sleep");
    let refused = remove().await.expect_err("a process in the directory");
    running.kill().expect("kill");
    running.wait().expect("wait");
    assert!(refused.contains("in use by"), "{refused}");
    get(format!("/api/worktrees/{worktree}/diff"))
        .await
        .assert_ok();
    assert_eq!(remove().await, Ok(true));
    assert!(!std::path::Path::new(&path).exists());
    git(
        &repo,
        &["rev-parse", "--verify", "-q", "patterm/feature-one"],
    );

    // A project deleted while Git is still making its worktree keeps the
    // folder, which may be in use. The hook holds Git there until then.
    let late = folders.path().join("late");
    let held = folders.path().join("held");
    let late = late.to_str().expect("UTF-8").to_owned();
    std::fs::create_dir(&late).expect("late");
    git(&late, &["init", "-q", "-b", "main"]);
    git(&late, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let hooks = format!("{late}/.git/hooks");
    std::fs::create_dir_all(&hooks).expect("hooks");
    let hook = format!("{hooks}/post-checkout");
    let wait = held.display();
    let script = |body: &str| {
        std::fs::write(&hook, format!("#!/bin/sh\n{body}\n")).expect("hook");
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("executable");
    };
    git(&late, &["config", "core.hooksPath", &hooks]);
    let deleted: serde_json::Value = send("POST", "/api/projects".into(), json!({ "path": late }))
        .await
        .assert_ok()
        .json();
    let deleted = deleted["project"]["id"].as_str().expect("id");
    // A failing hook fails the request once the folder exists, so it's listed.
    script("exit 1");
    let path = format!("/api/projects/{deleted}/worktrees");
    let failed = send("POST", path.clone(), json!({ "name": "Bad Hook" })).await;
    assert!(!failed.status.is_success());
    let listed: serde_json::Value = get(path).await.assert_ok().json();
    let bad_hook = format!("{late}/.worktrees/bad-hook");
    assert_eq!(listed["worktrees"][0]["worktreePath"], bad_hook);

    script(&format!(
        "touch {wait}; while [ -e {wait} ]; do sleep 0.02; done"
    ));
    let draft = format!("{late}/.worktrees/too-late/draft.txt");
    let (made, ()) = tokio::join!(
        async {
            send(
                "POST",
                format!("/api/projects/{deleted}/worktrees"),
                json!({ "name": "Too Late" }),
            )
            .await
        },
        async {
            while !held.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            std::fs::write(&draft, "mine").expect("draft");
            send("DELETE", format!("/api/projects/{deleted}"), json!({}))
                .await
                .assert_ok();
            std::fs::remove_file(&held).expect("let Git finish");
        }
    );
    made.assert_status(409).assert_exact_json(json!({ "message":
        "Something this needs, such as its project, has been deleted. Refresh and try again." }));
    assert_eq!(std::fs::read_to_string(&draft).expect("draft"), "mine");

    // Timers: a reminder with the default message. The owner is a real
    // process row so the registration guard accepts it.
    sqlx::query(
        "insert into processes (id, project_id, kind, name, status, created_at, updated_at)
         values ('process_1', ?, 'command', 'shell', 'closed',
           '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
    )
    .bind(&project)
    .execute(app.db.write())
    .await
    .expect("the timer owner process");
    send(
        "POST",
        "/api/timers".into(),
        json!({ "seconds": -1, "owner_process_id": "process_1" }),
    )
    .await
    .assert_status(422)
    .assert_exact_json(json!({ "message": "seconds must be zero or more" }));
    for (seconds, owner, message) in [
        (1e19, "process_1", "A timer can wait at most a year"),
        (
            60.0,
            "process_gone",
            "The timer's owner process no longer exists",
        ),
    ] {
        send(
            "POST",
            "/api/timers".into(),
            json!({ "seconds": seconds, "owner_process_id": owner }),
        )
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "message": message }));
    }
    let timer: serde_json::Value = send(
        "POST",
        "/api/timers".into(),
        json!({ "seconds": 60, "owner_process_id": "process_1", "label": " later " }),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(timer["kind"], "delay");
    assert_eq!(timer["status"], "pending");
    assert_eq!(timer["label"], "later");
    assert_eq!(
        timer["body"],
        "[system] Your timer has completed. Please resume from the current state and inspect what changed next."
    );
    assert_eq!(
        timer["firesAtUnixMs"].as_i64().expect("deadline")
            - timer["createdAtUnixMs"].as_i64().expect("created"),
        60_000
    );

    // Uploads keep their bytes under a safe name.
    let uploaded: serde_json::Value = app
        .post("/api/upload?name=..%2Fmy%20notes.txt")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body("hello\n")
        .await
        .assert_ok()
        .json();
    let stored = uploaded["path"].as_str().expect("path");
    let uploads = server._data.path().join("uploads");
    assert!(
        stored.starts_with(uploads.to_str().expect("UTF-8")),
        "{stored}"
    );
    assert!(stored.ends_with("-my_notes.txt"), "{stored}");
    assert_eq!(std::fs::read_to_string(stored).expect("upload"), "hello\n");
    // A large non-image upload streams in without a Content-Length and is
    // stored; images stay capped at 10 MiB.
    let big: serde_json::Value = app
        .post("/api/upload?name=big.bin")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(vec![b'x'; 10 * 1024 * 1024 + 1])
        .await
        .assert_ok()
        .json();
    let big_path = big["path"].as_str().expect("path");
    assert_eq!(
        std::fs::metadata(big_path).expect("stored").len(),
        (10 * 1024 * 1024 + 1) as u64
    );
    let mut image = vec![0_u8; 10 * 1024 * 1024 + 1];
    image[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    app.post("/api/upload?name=huge.png")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(image)
        .await
        .assert_status(413);
    app.post("/api/upload?name=too-big")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header(
            "content-length",
            (patterm_server::uploads::MAX_UPLOAD_BYTES + 1).to_string(),
        )
        .body("x")
        .await
        .assert_status(413);

    // An explicit paired host must be known and connected; it never falls
    // back to local, and host with process_id is refused.
    run_sql(
        &app.db,
        "insert into paired_hosts
           (host_id, name, url, credential, show_agents, created_at, updated_at)
         values
           ('host_00000000-0000-4000-8000-000000000001', 'offline',
            'http://127.0.0.1:9', x'00', 1,
            '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
    )
    .await
    .expect("paired host fixture");
    patterm_server::relay::names_changed(&server.app.peers);
    for (query, status) in [
        ("name=x&host=offline", 502),
        ("name=x&process_id=offline:new-conversation", 502),
        ("name=x&host=ghost", 400),
        ("name=x&process_id=ghost:new-conversation", 400),
        (
            "name=x&host=offline&process_id=offline:new-conversation",
            400,
        ),
    ] {
        app.post(format!("/api/upload?{query}"))
            .header("host", HOST)
            .header("origin", ORIGIN)
            .body("hello\n")
            .await
            .assert_status(status);
    }
}

#[tokio::test]
async fn agent_files_search_and_resolve_prompt_files() {
    let server = server(None).await;
    let app = &server.app;
    let folders = tempfile::tempdir().expect("folders");
    let root = folders.path().join("work");
    let write = |relative: &str, content: &[u8]| {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        std::fs::write(path, content).expect("file");
    };
    write(".gitignore", b"*.log\n");
    write("src/main.rs", b"fn main() {}\n");
    write("src/debug.log", b"");
    write("README.md", b"hello\n");
    std::fs::write(folders.path().join("outside.txt"), "no\n").expect("outside");
    std::os::unix::fs::symlink(folders.path().join("outside.txt"), root.join("escape.txt"))
        .expect("link");
    let cwd = root.to_str().expect("UTF-8").to_owned();
    run_sql(
        &app.db,
        &format!(
            "insert into processes (id, project_id, kind, name, status, cwd, created_at, updated_at) values
               ('process_files', 'project_personal', 'agent', 'Agent', 'running', '{cwd}', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
             insert into sessions (id, project_id, process_id, harness, session_role, started_at, mcp_identity, display_name) values
               ('session_files', 'project_personal', 'process_files', 'claude', 'orchestrator', '2026-12-01T00:00:00.000Z', 'identity-files', 'Agent')"
        ),
    )
    .await
    .expect("fixture");

    let get = |path: &str| app.get(path).header("host", HOST);
    let found: serde_json::Value = get("/api/agents/process_files/files?query=main")
        .await
        .assert_ok()
        .json();
    assert_eq!(
        found[0],
        json!({ "path": "src/main.rs", "name": "main.rs", "matches": [4, 5, 6, 7] })
    );
    let listed: serde_json::Value = get("/api/agents/process_files/files?query=src/")
        .await
        .assert_ok()
        .json();
    assert_eq!(
        listed,
        json!([{ "path": "src/main.rs", "name": "main.rs" }])
    );
    write("shots/ridge one.png", b"\x89PNG\r\n\x1a\n");
    std::fs::write(folders.path().join("outside.png"), b"\x89PNG\r\n\x1a\n").expect("image");
    std::os::unix::fs::symlink(folders.path().join("outside.png"), root.join("escape.png"))
        .expect("link");
    for path in [
        "shots/ridge%20one.png".to_owned(),
        format!("{cwd}/shots/ridge%20one.png"),
    ] {
        let reply: serde_json::Value = get(&format!("/api/agents/process_files/image?path={path}"))
            .await
            .assert_ok()
            .json();
        assert_eq!(reply["mime"], "image/png");
        assert_eq!(reply["data"], "iVBORw0KGgo=");
    }
    write("large.png", b"\x89PNG\r\n\x1a\n");
    std::fs::OpenOptions::new()
        .write(true)
        .open(root.join("large.png"))
        .unwrap()
        .set_len(10 * 1024 * 1024 + 1)
        .unwrap();
    for path in [
        "large.png",
        "../outside.png",
        "escape.png",
        "README.md",
        "shots",
        "/unavailable/outside.png",
    ] {
        get(&format!("/api/agents/process_files/image?path={path}"))
            .await
            .assert_status(404);
    }

    get("/api/agents/process_files/files?limit=51")
        .await
        .assert_status(422);
    get("/api/agents/process_missing/files")
        .await
        .assert_status(404);

    let uploaded: serde_json::Value = app
        .post("/api/upload?name=notes.txt")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body("hello\n")
        .await
        .assert_ok()
        .json();
    let stored = uploaded["path"].as_str().expect("path").to_owned();
    let binary: serde_json::Value = app
        .post("/api/upload?name=a.png")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(vec![0_u8, 1, 2])
        .await
        .assert_ok()
        .json();
    let binary = binary["path"].as_str().expect("path").to_owned();

    use patterm_protocol::agents::AgentAttachment;
    use patterm_server::agents::files::resolve;
    let attachment = |path: &str| AgentAttachment {
        path: path.to_owned(),
        name: None,
        mime: None,
    };
    let refs = |paths: &[&str]| {
        paths
            .iter()
            .map(|path| (*path).to_owned())
            .collect::<Vec<_>>()
    };
    let (references, attachments) = resolve(
        app,
        "process_files",
        &refs(&["src/main.rs", "src/", "src/main.rs"]),
        &[attachment(&stored)],
    )
    .await
    .expect("resolved");
    let real = std::fs::canonicalize(&root).expect("real");
    assert_eq!(references.len(), 2);
    assert_eq!(references[0].relative_path, "src/main.rs");
    assert_eq!(
        references[0].path,
        real.join("src/main.rs").to_str().expect("UTF-8")
    );
    assert_eq!(references[1].name, "src/");
    assert!(references[1].directory);
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].mime, "text/plain");
    assert_eq!(attachments[0].size, 6);

    let refused = |references: Vec<String>, attachments: Vec<AgentAttachment>| {
        let app = app.0.clone();
        async move {
            resolve(&app, "process_files", &references, &attachments)
                .await
                .expect_err("refused")
                .to_string()
        }
    };
    for (reference, message) in [
        (
            "../outside.txt",
            "File reference is outside the agent working directory",
        ),
        (
            "escape.txt",
            "File reference is outside the agent working directory",
        ),
        ("src", "Directory references must end with /: src"),
        (
            "README.md/",
            "File reference is not a directory: README.md/",
        ),
        ("gone.rs", "File reference not found: gone.rs"),
        (
            "./",
            "File reference names the agent working directory itself",
        ),
    ] {
        let error = refused(refs(&[reference]), Vec::new()).await;
        assert!(error.contains(message), "{reference}: {error}");
    }
    let outside = folders.path().join("outside.txt");
    for (path, message) in [
        (
            outside.to_str().expect("UTF-8"),
            "Attachment is not a managed upload",
        ),
        (
            binary.as_str(),
            "Attachment content is not text, a supported image, a PDF, a document (.docx, .odt or .rtf) or an MP4, QuickTime or WebM video",
        ),
    ] {
        let error = refused(Vec::new(), vec![attachment(path)]).await;
        assert!(error.contains(message), "{path}: {error}");
    }

    // A Word document reaches its agent as its text, under its own name,
    // and the original stays where it was uploaded.
    let upload = |name: &str, body: Vec<u8>| {
        let request = app
            .post(format!("/api/upload?name={name}"))
            .header("host", HOST)
            .header("origin", ORIGIN)
            .body(body);
        async move {
            let uploaded: serde_json::Value = request.await.assert_ok().json();
            uploaded["path"].as_str().expect("path").to_owned()
        }
    };
    let word = upload(
        "Contract.docx",
        word_package(WORD_MAIN, "Clause 7: the fee is &#163;1,200"),
    )
    .await;
    let (_, attachments) = resolve(
        app,
        "process_files",
        &[],
        &[AgentAttachment {
            path: word.clone(),
            name: Some("Contract A.docx".into()),
            mime: None,
        }],
    )
    .await
    .expect("Word document resolved");
    assert_eq!(attachments[0].name, "Contract A.docx");
    assert_eq!(attachments[0].mime, "text/plain");
    assert_eq!(
        attachments[0].path,
        format!(
            "{}.txt",
            std::fs::canonicalize(&word).expect("real").display()
        )
    );
    let text = std::fs::read_to_string(&attachments[0].path).expect("text");
    assert!(text.contains("Word document \"Contract A.docx\""), "{text}");
    assert!(text.contains("Clause 7: the fee is £1,200"), "{text}");
    assert!(std::fs::metadata(&word).expect("original kept").is_file());

    // OpenDocument text and Rich Text take the same path.
    let odt = upload(
        "Contract.odt",
        odt_package("Clause 8: the fee is &#163;4,750"),
    )
    .await;
    let rtf = upload(
        "Contract.rtf",
        br"{\rtf1\ansi{\fonttbl{\f0 Arial;}}\pard Clause 9: the fee is \'a3900\par}".to_vec(),
    )
    .await;
    for (path, name, noun, clause) in [
        (
            &odt,
            "Contract B.odt",
            "OpenDocument text document",
            "Clause 8: the fee is £4,750",
        ),
        (
            &rtf,
            "Contract C.rtf",
            "Rich Text document",
            "Clause 9: the fee is £900",
        ),
    ] {
        let (_, attachments) = resolve(
            app,
            "process_files",
            &[],
            &[AgentAttachment {
                path: path.clone(),
                name: Some(name.into()),
                mime: None,
            }],
        )
        .await
        .expect("document resolved");
        assert_eq!(attachments[0].mime, "text/plain");
        let text = std::fs::read_to_string(&attachments[0].path).expect("text");
        assert!(text.contains(&format!("{noun} \"{name}\"")), "{text}");
        assert!(text.contains(clause), "{text}");
        assert!(
            !text.contains("fonttbl") && !text.contains("Arial"),
            "{text}"
        );
        assert!(std::fs::metadata(path).expect("original kept").is_file());
    }
    // Rich Text in a code page Patterm can't read still goes as its source.
    let japanese = br"{\rtf1\ansi\ansicpg932 \'82\'a0\par}";
    let source = upload("Japanese.rtf", japanese.to_vec()).await;
    let (_, attachments) = resolve(
        app,
        "process_files",
        &[],
        &[AgentAttachment {
            path: source,
            name: Some("Japanese.rtf".into()),
            mime: None,
        }],
    )
    .await
    .expect("Rich Text source resolved");
    assert_eq!(attachments[0].mime, "text/plain");
    assert_eq!(
        std::fs::read(&attachments[0].path).expect("source"),
        japanese.to_vec()
    );

    // A video goes to its agent as the upload itself, bytes untouched, up to
    // 100 MiB, whatever its name says. Its stored path ends in its type.
    let video = |header: &[u8], size: usize| {
        let mut bytes = header.to_vec();
        bytes.resize(size, 0);
        bytes
    };
    let quicktime: &[u8] = b"\0\0\0\x14ftypqt  \0\0\x02\0qt  ";
    let mp4: &[u8] = b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2avc1mp41";
    let webm: &[u8] = b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\xf7\x81\x01\x42\xf2\x81\x04\x42\xf3\x81\x08\x42\x82\x84webm";
    for (name, body, mime, suffix) in [
        (
            "Screen%20Recording.mov",
            video(quicktime, 12 * 1024 * 1024),
            "video/quicktime",
            "-Screen_Recording.mov",
        ),
        ("notes.txt", video(mp4, 4096), "video/mp4", "-notes.txt.mp4"),
        (
            "recording",
            video(webm, 4096),
            "video/webm",
            "-recording.webm",
        ),
    ] {
        let path = upload(name, body.clone()).await;
        assert!(path.ends_with(suffix), "{path}");
        let (_, attachments) = resolve(
            app,
            "process_files",
            &[],
            &[AgentAttachment {
                path: path.clone(),
                name: Some("My clip".into()),
                mime: Some("text/plain".into()),
            }],
        )
        .await
        .expect("video resolved");
        assert_eq!(attachments[0].mime, mime);
        assert_eq!(attachments[0].name, "My clip");
        assert_eq!(attachments[0].size, body.len() as u64);
        assert_eq!(
            attachments[0].path,
            std::fs::canonicalize(&path)
                .expect("real")
                .display()
                .to_string()
        );
        assert_eq!(std::fs::read(&path).expect("original"), body);
    }
    for name in ["big.mp4", "big.bin"] {
        app.post(format!("/api/upload?name={name}"))
            .header("host", HOST)
            .header("origin", ORIGIN)
            .header(
                "content-length",
                (patterm_server::uploads::MAX_UPLOAD_BYTES + 1).to_string(),
            )
            .body("x")
            .await
            .assert_status(413);
    }
    // Send real archives on both sides of the inline limit, then open
    // the exact managed path returned by prompt resolution.
    for size in [123, 11 * 1024 * 1024] {
        use std::io::{Cursor, Read as _, Write as _};
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(
            "source.bin",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        let original = vec![0x5a; size];
        zip.write_all(&original).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let length = bytes.len() as u64;
        let path = upload("Bundle.zip", bytes).await;
        let (_, attachments) = resolve(
            app,
            "process_files",
            &[],
            &[AgentAttachment {
                path: path.clone(),
                name: Some("Bundle.zip".into()),
                mime: None,
            }],
        )
        .await
        .expect("archive resolved");
        let archive = &attachments[0];
        assert_eq!(archive.name, "Bundle.zip");
        assert_eq!(archive.mime, "application/zip");
        assert_eq!(archive.size, length);
        assert_eq!(
            archive.path,
            std::fs::canonicalize(path).unwrap().display().to_string()
        );
        assert!(!std::path::Path::new(&format!("{}.txt", archive.path)).exists());
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&archive.path).unwrap()).unwrap();
        let mut contents = Vec::new();
        zip.by_name("source.bin")
            .unwrap()
            .read_to_end(&mut contents)
            .unwrap();
        assert_eq!(contents, original);
    }
    // Other ISO media and Matroska files are not videos here.
    let audio = upload("song.m4a", video(b"\0\0\0\x1cftypM4A \0\0\x02\0", 64)).await;
    let matroska = upload(
        "clip.mkv",
        video(b"\x1a\x45\xdf\xa3\xa3\x42\x82\x88matroska", 64),
    )
    .await;
    for path in [audio, matroska] {
        let error = refused(Vec::new(), vec![attachment(&path)]).await;
        assert!(
            error.contains("or an MP4, QuickTime or WebM video"),
            "{path}: {error}"
        );
    }

    let archive = upload("Contract.docx", word_package("application/zip", "x")).await;
    let macros = upload(
        "Contract.docm",
        word_package(
            "application/vnd.ms-word.document.macroEnabled.main+xml",
            "x",
        ),
    )
    .await;
    let legacy = upload(
        "Contract.doc",
        vec![0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0],
    )
    .await;
    for (path, name, message) in [
        (
            archive,
            "Contract.docx",
            "Attachment content is not text, a supported image, a PDF, a document",
        ),
        (
            macros,
            "Contract.docm",
            "Macro-enabled Word documents and Word templates aren't supported",
        ),
        (
            legacy,
            "Contract.doc",
            "Password-protected Word documents and older .doc files aren't supported",
        ),
    ] {
        let error = refused(
            Vec::new(),
            vec![AgentAttachment {
                path: path.clone(),
                name: Some(name.into()),
                mime: None,
            }],
        )
        .await;
        assert!(error.contains(message), "{name}: {error}");
    }
}

const WORD_MAIN: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";

/// A minimal Word package whose main part declares `main` and whose one
/// paragraph holds `text`, as XML.
fn word_package(main: &str, text: &str) -> Vec<u8> {
    use std::io::Write as _;
    let mut out = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut out);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("[Content_Types].xml", options)
        .expect("types");
    write!(
        zip,
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/document.xml" ContentType="{main}"/></Types>"#
    )
    .expect("types");
    zip.start_file("word/document.xml", options)
        .expect("document");
    write!(
        zip,
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"#
    )
    .expect("document");
    zip.finish().expect("zip");
    out.into_inner()
}

/// A minimal OpenDocument text package whose one paragraph holds `text`.
fn odt_package(text: &str) -> Vec<u8> {
    use std::io::Write as _;
    let mut out = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut out);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("mimetype", options).expect("mimetype");
    zip.write_all(b"application/vnd.oasis.opendocument.text")
        .expect("mimetype");
    zip.start_file("content.xml", options).expect("content");
    write!(
        zip,
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:text><text:p>{text}</text:p></office:text></office:body></office:document-content>"#
    )
    .expect("content");
    zip.finish().expect("zip");
    out.into_inner()
}

/// The Scheduled page's routines, saved and read as the owner.
#[tokio::test]
async fn routines_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let get = |path: &str| app.get(path).header("host", HOST);
    let send = |method: &str, path: String, body: serde_json::Value| {
        let request = match method {
            "POST" => app.post(path),
            "PUT" => app.put(path),
            _ => app.delete(path),
        };
        request
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };
    send(
        "POST",
        "/api/routines".into(),
        json!({ "name": "Late", "time": "25:00" }),
    )
    .await
    .assert_status(422)
    .assert_exact_json(json!({ "message": "time must be HH:MM in 24-hour time" }));
    send(
        "POST",
        "/api/routines".into(),
        json!({ "name": "Odd", "colour": "red" }),
    )
    .await
    .assert_status(422);

    // The owner may make a workspace routine, which reads every project.
    let created: serde_json::Value = send(
        "POST",
        "/api/routines".into(),
        json!({
            "name": " Morning brief ", "project_id": null, "enabled": false, "days": [5, 1, 1],
            "time": "07:30", "timezone": "Europe/London", "prompt": "Brief {{date}}", "delivery": "none"
        }),
    )
    .await
    .assert_ok()
    .json();
    let routine = created["routine_id"].as_str().expect("id").to_owned();
    assert_eq!(created["name"], "Morning brief");
    assert_eq!(created["project_id"], serde_json::Value::Null);
    assert_eq!(created["days"], json!([1, 5]));
    assert_eq!(
        created["created_by"],
        json!({ "type": "user", "id": null, "name": null })
    );
    assert_eq!(created["next_run_at"], serde_json::Value::Null);

    // Enabling schedules it; a null clears what it names.
    let updated: serde_json::Value = send(
        "PUT",
        format!("/api/routines/{routine}"),
        json!({ "enabled": true, "harness": "codex", "model": "gpt-5", "service_tier": "priority" }),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(updated["service_tier"], "priority");
    assert!(updated["next_run_at"].as_str().is_some(), "{updated}");
    send(
        "PUT",
        format!("/api/routines/{routine}"),
        json!({ "harness": "claude", "model": "opus", "service_tier": "priority" }),
    )
    .await
    .assert_status(422);
    let listed: serde_json::Value = get("/api/routines").await.assert_ok().json();
    assert_eq!(listed["routines"].as_array().map(Vec::len), Some(1));

    get(&format!("/api/routines/{routine}/runs?limit=2"))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "runs": [] }));
    get(&format!("/api/routines/{routine}/runs?limit=0"))
        .await
        .assert_status(422);
    get(&format!("/api/routine-runs?routine_id={routine}&offset=1"))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "runs": [] }));
    get("/api/routine-runs/routine_run_nope")
        .await
        .assert_status(404);

    // Before agents are reconciled, nothing starts and the schedule stays.
    send("POST", format!("/api/routines/{routine}/run"), json!({}))
        .await
        .assert_status(422);
    let kept: serde_json::Value = get("/api/routines").await.assert_ok().json();
    assert_eq!(kept["routines"][0]["next_run_at"], updated["next_run_at"]);

    // The sweep settles runs whose agent never started or has ended, and
    // leaves a live one alone.
    run_sql(
        &app.db,
        &format!(
            "insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
               ('process_gone', 'project_personal', 'agent', 'Gone', 'exited', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
               ('process_done', 'project_personal', 'agent', 'Done', 'exited', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
               ('process_live', 'project_personal', 'agent', 'Live', 'running', 'working', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
             insert into routine_runs (id, routine_id, scheduled_for, started_at, reported_at, process_id, status, report_status, created_at) values
               ('run_unbound', '{routine}', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z', null, null, 'running', null, '2026-12-01T01:00:00.000Z'),
               ('run_gone', '{routine}', '2026-12-01T02:00:00.000Z', '2026-12-01T02:00:00.000Z', null, 'process_gone', 'running', null, '2026-12-01T02:00:00.000Z'),
               ('run_done', '{routine}', '2026-12-01T03:00:00.000Z', '2026-12-01T03:00:00.000Z', '2026-12-01T03:05:00.000Z', 'process_done', 'reported', 'completed', '2026-12-01T03:00:00.000Z'),
               ('run_live', '{routine}', '2026-12-01T04:00:00.000Z', '2026-12-01T04:00:00.000Z', null, 'process_live', 'running', null, '2026-12-01T04:00:00.000Z')"
        ),
    )
    .await
    .expect("fixture");
    app.routines.sweep(app).await.expect("sweep");
    let swept: serde_json::Value = get(&format!("/api/routines/{routine}/runs"))
        .await
        .assert_ok()
        .json();
    let settled = |run_id: &str| {
        let run = swept["runs"]
            .as_array()
            .and_then(|runs| runs.iter().find(|run| run["run_id"] == run_id))
            .expect("run");
        (
            run["status"].as_str().unwrap_or_default().to_owned(),
            run["excerpt"].as_str().map(str::to_owned),
            run["finished_at"].is_string(),
        )
    };
    assert_eq!(
        settled("run_unbound"),
        (
            "failed".into(),
            Some("The run's agent never started.".into()),
            true
        )
    );
    assert_eq!(
        settled("run_gone"),
        (
            "failed".into(),
            Some("The agent ended before it reported.".into()),
            true
        )
    );
    assert_eq!(settled("run_done"), ("reported".into(), None, true));
    assert_eq!(settled("run_live"), ("running".into(), None, false));

    // A project's caller can't delete a routine that ran in another project
    // before it moved: its runs there would go with it. The owner can.
    let routine_row = |id: &str, project: &str, run_at: Option<&str>, enabled: bool| {
        format!(
            "insert into routines (id, project_id, name, enabled, days, time, timezone, harness, created_by_type,
               next_run_at, run_at, created_at, updated_at)
             values ('{id}', '{project}', '{id}', {}, '[1]', '09:00', 'UTC', 'claude', 'user',
               {next}, {run_at}, '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');",
            i64::from(enabled),
            next = match (run_at, enabled) {
                (Some(_), true) => "'2027-01-01T00:00:00.000Z'",
                _ => "null",
            },
            run_at = run_at.map_or("null".to_owned(), |at| format!("'{at}'")),
        )
    };
    let runs_in = |project: &'static str| async move {
        let count: i64 =
            sqlx::query_scalar("select count(*) from routine_runs where project_id = ?")
                .bind(project)
                .fetch_one(app.db.read())
                .await
                .expect("runs");
        count
    };
    run_sql(
        &app.db,
        &format!(
            "insert into projects (id, name, path, created_at, updated_at) values
               ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
               ('project_b', 'B', '/tmp/b', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
             {}{}
             insert into routine_runs (id, routine_id, project_id, scheduled_for, status, created_at) values
               ('run_before_move', 'routine_moved', 'project_a', '2026-12-01T01:00:00.000Z', 'reported', '2026-12-01T01:00:00.000Z'),
               ('run_at_home', 'routine_home', 'project_b', '2026-12-01T01:00:00.000Z', 'reported', '2026-12-01T01:00:00.000Z');",
            routine_row("routine_moved", "project_b", None, true),
            routine_row("routine_home", "project_b", None, true),
        ),
    )
    .await
    .expect("moved routine");
    let delete = |routine: &'static str, within: patterm_server::routines::Within<'static>| async move {
        app.routines.delete(app, routine, within).await
    };
    use patterm_server::routines::{Problem, Within};
    match delete("routine_moved", Within::Project("project_b")).await {
        Err(Problem::Refused(message)) => {
            assert!(message.contains("runs from another project"), "{message}")
        }
        other => panic!(
            "a project's caller deleted a moved routine: {:?}",
            other.is_ok()
        ),
    }
    assert_eq!(runs_in("project_a").await, 1);
    assert!(
        delete("routine_home", Within::Project("project_b"))
            .await
            .is_ok()
    );
    assert!(delete("routine_moved", Within::Workspace).await.is_ok());
    assert_eq!(runs_in("project_a").await, 0);

    // Two saves that each would take a project's last pending one-off
    // place: only one does, whether it creates one or turns one back on.
    let soon = "2027-01-01T00:00:00.000Z";
    let pending: String = (0..19)
        .map(|n| routine_row(&format!("routine_once_{n}"), "project_a", Some(soon), true))
        .collect();
    run_sql(
        &app.db,
        &format!(
            "{pending}{}{}",
            routine_row("routine_paused_1", "project_a", Some(soon), false),
            routine_row("routine_paused_2", "project_a", Some(soon), false),
        ),
    )
    .await
    .expect("pending one-offs");
    let run_at = (jiff::Timestamp::now() + std::time::Duration::from_secs(3600)).to_string();
    let one_off = || {
        send(
            "POST",
            "/api/routines".into(),
            json!({ "name": "Once", "project_id": "project_a", "run_at": run_at }),
        )
    };
    let (first, second) = tokio::join!(one_off(), one_off());
    let mut statuses = [first.status(), second.status()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 422]);
    let created = if first.status() == 200 { first } else { second };
    let created: serde_json::Value = created.json();
    let created = created["routine_id"].as_str().expect("id").to_owned();
    send("DELETE", format!("/api/routines/{created}"), json!({}))
        .await
        .assert_ok();
    let resume = |routine: &str| {
        send(
            "PUT",
            format!("/api/routines/{routine}"),
            json!({ "enabled": true, "run_at": run_at }),
        )
    };
    let (first, second) = tokio::join!(resume("routine_paused_1"), resume("routine_paused_2"));
    let mut statuses = [first.status(), second.status()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 422]);
    let waiting: i64 = sqlx::query_scalar(
        "select count(*) from routines where project_id = 'project_a' and run_at is not null
         and enabled = 1 and next_run_at is not null",
    )
    .fetch_one(app.db.read())
    .await
    .expect("pending");
    assert_eq!(waiting, 20);
    run_sql(
        &app.db,
        "delete from routines where project_id = 'project_a'",
    )
    .await
    .expect("cleared");

    send("DELETE", format!("/api/routines/{routine}"), json!({}))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "ok": true }));
    send("DELETE", format!("/api/routines/{routine}"), json!({}))
        .await
        .assert_status(404);
    get("/api/routines")
        .await
        .assert_ok()
        .assert_exact_json(json!({ "routines": [] }));
}

/// Settings › Bots and the client's bot reads: the assistant always leads
/// the list, and a saved bot's state follows its settings.
#[tokio::test]
async fn bots_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let get = |path: &str| app.get(path).header("host", HOST);
    let put = |body: serde_json::Value| {
        app.put("/api/settings/bots")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(&body)
    };

    let overview: serde_json::Value = get("/api/settings/bots").await.json();
    assert_eq!(overview["bots"][0]["id"], json!("assistant"));
    assert_eq!(overview["bots"][0]["purview"], json!({ "kind": "all" }));
    assert_eq!(overview["bots"][0]["pinned"], json!(false));
    assert_eq!(overview["voices"].as_array().map(Vec::len), Some(9));
    assert_eq!(overview["remote"], json!([]));
    assert_eq!(overview["states"][0]["bot_id"], json!("assistant"));
    app.post("/api/bots/voice/start")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({}))
        .await
        .assert_status(404);

    let initial_revision = overview["revision"].clone();
    let initial_bots = overview["bots"].clone();
    let raw = patterm_server::settings::read_raw(&app.db, "bots.v1")
        .await
        .expect("read bot settings")
        .expect("migrated bot settings");
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(raw.as_bytes());
    let stored_revision = hex::encode(&digest[..8]);
    assert_eq!(initial_revision, json!(stored_revision));

    put(json!({ "bots": "everyone" })).await.assert_status(422);

    // Leaving the assistant out keeps it; pinned persists on each bot.
    let saved: serde_json::Value = put(json!({
        "bots": [{
            "id": "helper", "name": "Helper", "enabled": false, "pinned": true, "harness": "codex",
            "avatar": { "kind": "emoji", "emoji": "🦊", "look": {
                "color": "graphite", "shape": "circle", "finish": "soft", "marking": "none", "eyes": "sparkle",
                "mouth": "smile", "cheeks": false, "hat": "none", "accent": "violet", "idle": "blink",
            } },
        }],
        "userName": "Sam",
        "revision": initial_revision,
    }))
    .await
    .json();
    let ids: Vec<&str> = saved["bots"]
        .as_array()
        .expect("bots")
        .iter()
        .filter_map(|bot| bot["id"].as_str())
        .collect();
    assert_eq!(ids, ["assistant", "helper"]);
    assert_eq!(saved["bots"][0]["pinned"], json!(false));
    assert_eq!(saved["bots"][1]["pinned"], json!(true));
    assert_eq!(saved["userName"], json!("Sam"));

    // A save sends only what it changes: the name alone keeps the bots,
    // and the list alone keeps the name.
    let renamed: serde_json::Value = put(json!({ "userName": "Alex" })).await.json();
    assert_eq!(renamed["bots"].as_array().map(Vec::len), Some(2));
    assert_eq!(renamed["userName"], json!("Alex"));
    let revision = renamed["revision"].as_str().expect("revision").to_owned();
    let overview: serde_json::Value = get("/api/settings/bots").await.json();
    assert_eq!(overview["revision"], json!(revision));

    // A list saved over one that changed since it was read is refused.
    put(json!({ "bots": initial_bots, "revision": initial_revision }))
        .await
        .assert_status(409);
    // So is a bot the kept assistant's name would clash with.
    let mut clash = saved["bots"][1].clone();
    clash["id"] = json!("other");
    clash["name"] = json!("assistant");
    put(json!({ "bots": [clash] })).await.assert_status(422);
    let cleared: serde_json::Value = put(json!({ "bots": [], "revision": revision }))
        .await
        .json();
    assert_eq!(cleared["bots"].as_array().map(Vec::len), Some(1));
    assert_eq!(cleared["userName"], json!("Alex"));
    put(json!({ "bots": [saved["bots"][1].clone()] }))
        .await
        .assert_ok();

    let states: serde_json::Value = get("/api/bots/state").await.json();
    assert_eq!(states["bots"].as_array().map(Vec::len), Some(2));
    get("/api/bots/helper/state")
        .await
        .assert_exact_json(json!({
            "bot_id": "helper",
            "enabled": false,
            "process_id": null,
            "voice": { "available": false, "active": false },
            "focus": { "enabled": false, "since": null, "pending": 0, "allowed": false },
        }));

    // A bot this version can't read is left out, and nothing is saved over
    // it, even when another bot needs its profile copied.
    let stored = || async {
        let raw = patterm_server::settings::read_raw(&app.db, "bots.v1")
            .await
            .expect("read bot settings")
            .expect("bot settings");
        serde_json::from_str::<serde_json::Value>(&raw).expect("bot settings JSON")
    };
    let mut value = stored().await;
    let bots = value["bots"].as_array_mut().expect("bots");
    bots[1].as_object_mut().expect("helper").remove("harness");
    let mut newer = saved["bots"][1].clone();
    newer["id"] = json!("newer");
    newer["name"] = json!("Newer");
    newer["harness"] = json!("from-a-newer-version");
    bots.push(newer);
    sqlx::query("update settings set value = ? where key = 'bots.v1'")
        .bind(value.to_string())
        .execute(app.db.write())
        .await
        .expect("seed");
    let overview: serde_json::Value = get("/api/settings/bots").await.json();
    assert_eq!(overview["bots"].as_array().map(Vec::len), Some(2));
    let refused = put(json!({ "userName": "Sam" })).await;
    refused.assert_status(422);
    let refused: serde_json::Value = refused.json();
    let message = refused["message"].as_str().expect("message");
    assert!(message.contains("can't read Newer"), "{message}");
    assert_eq!(stored().await, value);
}

/// A client that reconnects reads each bot's live presence with its states:
/// on during a user turn, off once it ends, and never on for background work,
/// which sends no presence events of its own to correct a stale indicator.
#[tokio::test]
async fn bot_states_carry_live_presence_for_resync() {
    use patterm_protocol::conversation::{Change, Message, MessageKind, Role, Tool};

    let server = server(None).await;
    let app = &server.app;
    let presence = || async {
        let states: serde_json::Value =
            app.get("/api/bots/state").header("host", HOST).await.json();
        assert_eq!(
            states["presences"].as_array().map(Vec::len),
            Some(1),
            "{states}"
        );
        states["presences"][0].clone()
    };
    let tool = |id: &str, name: &str| Change::Replace {
        message: Box::new(Message {
            tool: Some(Tool::new(name)),
            ..Message::new(id, Role::Assistant, MessageKind::Tool, "")
        }),
    };
    let idle = json!({ "botId": "assistant", "active": false });

    assert_eq!(presence().await, idle);

    // A foreground turn shows its indicator, and its latest step.
    app.bots.mark_user_turn(&app.0, "assistant", "process_bot");
    assert_eq!(
        presence().await,
        json!({ "botId": "assistant", "active": true, "category": "thinking", "emoji": "💭", "label": "Thinking" })
    );
    app.bots
        .observe_change(&app.0, "process_bot", &tool("call_1", "send_chat_message"));
    assert_eq!(presence().await["label"], json!("Replying"));

    // The turn ends while the client is away; a resync sees it ended.
    app.bots.clear_presence(&app.0, "process_bot");
    assert_eq!(presence().await, idle);

    // Background work, tools and all, never turns it on.
    app.bots
        .mark_background_turn(&app.0, "assistant", "process_bot");
    app.bots
        .observe_change(&app.0, "process_bot", &tool("call_2", "run_command"));
    assert_eq!(presence().await, idle);
}

#[tokio::test]
async fn voice_start_over_socket_requires_the_controlling_client() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let origin = format!("http://127.0.0.1:{port}");
    let server = server_with(port, None, None).await;
    let app = &server.app;
    app.0.bots.ready(&app.0);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    run_sql(
        &app.db,
        "insert or replace into settings (key, value, updated_at) values
           ('bots.v1', json('{\"userName\":null,\"bots\":[{\"id\":\"assistant\",\"name\":\"Assistant\",\"enabled\":true,\"harness\":\"codex\",\"voice\":{\"enabled\":true},\"focus\":false,\"digests\":false,\"requests\":false,\"purview\":{\"kind\":\"all\"}}]}'), '2026-12-01T00:00:00.000Z');
         insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_assistant', 'Assistant', '/tmp/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
         insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
           ('process_assistant', 'project_assistant', 'agent', 'Assistant', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at) values
           ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T00:00:00.000Z');",
    )
    .await
    .expect("seed voice session");
    // Routes the bot's process to its session, as a launch does. No host is
    // attached, so following its events fails, which this test does not need.
    let _ = app.0.agents.track(&app.0, "session_assistant").await;
    let router = app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });

    let mut controller = Client::connect(port, Some(&origin))
        .await
        .expect("controller");
    let mut onlooker = Client::connect(port, Some(&origin))
        .await
        .expect("onlooker");
    assert_eq!(
        controller
            .call(
                "patterm:agent:subscribe",
                json!({ "process_id": "process_assistant", "subscribed": true }),
            )
            .await["result"]["controlling"],
        true
    );
    assert_eq!(
        onlooker
            .call(
                "patterm:agent:subscribe",
                json!({ "process_id": "process_assistant", "subscribed": true }),
            )
            .await["result"]["controlling"],
        false
    );

    let reply = onlooker
        .call(
            "patterm:voice:start",
            json!({ "bot_id": "assistant", "call_id": "call_1", "sdp": "v=0" }),
        )
        .await;
    assert_eq!(
        reply["error"],
        "This browser does not control the bot making the call"
    );

    let missing_call = controller
        .call(
            "patterm:voice:start",
            json!({ "bot_id": "assistant", "call_id": "" }),
        )
        .await;
    assert_eq!(missing_call["error"], "A voice call ID is required");

    let empty_sdp = controller
        .call(
            "patterm:voice:start",
            json!({ "bot_id": "assistant", "call_id": "call_1", "sdp": "   " }),
        )
        .await;
    assert_eq!(empty_sdp["error"], "A WebRTC offer is required");
}

#[tokio::test]
async fn opening_an_agent_that_cannot_wake_says_why() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let origin = format!("http://127.0.0.1:{port}");
    let server = server_with(port, None, None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at) values
           ('project_gone', 'Gone', '/nowhere', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
           ('process_gone', 'project_gone', 'agent', 'Gone', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, resume_id, mcp_identity, interface_mode, cwd, started_at, runtime_state) values
           ('session_gone', 'project_gone', 'process_gone', 'codex', 'agent', 'thread_gone', 'mcp_gone', 'integrated', '/nowhere/gone', '2026-12-01T00:00:00.000Z',
            json_object('hibernatedAt', '2026-12-01T00:00:00.000Z'))",
    )
    .await
    .expect("sleeping agent");
    app.agents
        .reconcile(app, Default::default())
        .await
        .expect("reconcile");
    let router = app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    let mut client = Client::connect(port, Some(&origin)).await.expect("client");
    // Rune offers a sync token and older clients don't; their replies are built apart.
    for sync in [json!({ "sync": "" }), json!({})] {
        let mut args =
            json!({ "process_id": "process_gone", "subscribed": true, "snapshot": true });
        args.as_object_mut()
            .expect("object")
            .extend(sync.as_object().expect("object").clone());
        let reply = client.call("patterm:agent:subscribe", args).await;
        let error = reply["result"]["wake_error"].as_str().unwrap_or_default();
        assert!(
            error.contains("its folder is missing: /nowhere/gone."),
            "{reply}"
        );
        assert!(reply["result"]["conversation"].is_object(), "{reply}");
    }
}

#[tokio::test]
async fn bot_send_with_a_client_message_id_never_delivers_twice() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let origin = format!("http://127.0.0.1:{port}");
    let server = server_with(port, None, None).await;
    let app = &server.app;
    app.0.bots.ready(&app.0);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    run_sql(
        &app.db,
        "insert or replace into settings (key, value, updated_at) values
           ('bots.v1', json('{\"userName\":null,\"bots\":[{\"id\":\"assistant\",\"name\":\"Assistant\",\"enabled\":true,\"harness\":\"codex\",\"voice\":{\"enabled\":false},\"focus\":false,\"digests\":false,\"requests\":false,\"purview\":{\"kind\":\"all\"}}]}'), '2026-12-01T00:00:00.000Z');
         insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_assistant', 'Assistant', '/tmp/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
         insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
           ('process_assistant', 'project_assistant', 'agent', 'Assistant', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at) values
           ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T00:00:00.000Z');
         insert into bot_messages (id, bot_id, role, channel, text, metadata, created_at) values
           ('msg_stored', 'assistant', 'user', 'patterm', 'hello', json('{\"clientMessageId\":\"0b6f5c2e-6a1d-4c39-9d64-3f0f6c1d2a01\"}'), '2026-12-01T00:00:01.000Z');",
    )
    .await
    .expect("seed bot session");
    let router = app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    let mut first = Client::connect(port, Some(&origin)).await.expect("client");
    first
        .call(
            "patterm:agent:subscribe",
            json!({ "process_id": "process_assistant", "subscribed": true }),
        )
        .await;
    let send = |client_message_id: &str| {
        json!({
            "bot_id": "assistant",
            "process_id": "process_assistant",
            "text": "hello",
            "client_message_id": client_message_id,
        })
    };
    let count = || async {
        sqlx::query_scalar::<_, i64>("select count(*) from bot_messages where role = 'user'")
            .fetch_one(app.db.read())
            .await
            .expect("count")
    };

    // A retry of a message that was stored returns it and delivers nothing:
    // this bot has no live host, so a delivery would fail.
    let retried = first
        .call(
            "patterm:bot:send",
            send("0b6f5c2e-6a1d-4c39-9d64-3f0f6c1d2a01"),
        )
        .await;
    assert_eq!(
        retried["result"]["message"]["id"], "msg_stored",
        "{retried}"
    );
    assert_eq!(retried["result"]["delivery"], serde_json::Value::Null);
    assert_eq!(
        retried["result"]["message"]["metadata"]["clientMessageId"],
        "0b6f5c2e-6a1d-4c39-9d64-3f0f6c1d2a01"
    );
    assert_eq!(count().await, 1);

    // A new message really is delivered; failing, it stores nothing, so the
    // client can retry it.
    let failed = first
        .call(
            "patterm:bot:send",
            send("0b6f5c2e-6a1d-4c39-9d64-3f0f6c1d2a02"),
        )
        .await;
    assert!(failed["error"].is_string(), "{failed}");
    assert_eq!(count().await, 1);
    let not_uuid = first.call("patterm:bot:send", send("client_3")).await;
    assert_eq!(not_uuid["error"], "Client message ID must be a UUID");
}

/// Direct assistant holds are internal: the caller/process/project tuple is
/// re-read in the writer, the row and its non-counted mark commit together,
/// no body enters the event, and active report timers are untouched.
#[tokio::test]
async fn focus_direct_hold_records_provenance_without_counting_or_timers() {
    use patterm_protocol::timers::{TimerKind, TimerStatus};
    use patterm_server::bots::inbox;
    use patterm_server::mcp::Caller;
    use patterm_server::timers::ReportWatch;

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_sender', 'Sender', '/tmp/sender', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
           ('project_assistant', 'Assistant', '/tmp/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
         insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
           ('process_sender', 'project_sender', 'agent', 'Sender', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
           ('process_assistant', 'project_assistant', 'agent', 'Assistant', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, mcp_identity) values
           ('session_sender', 'project_sender', 'process_sender', 'codex', 'child', null, '2026-12-01T00:00:00.000Z', 'identity_sender'),
           ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T00:00:00.000Z', 'identity_assistant')",
    )
    .await
    .expect("fixture");
    let sender = Caller::resolve(&app.db, "identity_sender")
        .await
        .expect("sender");
    assert_eq!(sender.project_id, "project_sender");

    // Focus off and no backlog: the direct lane does not hold, so
    // public send_message's ordinary path is unchanged.
    assert!(
        inbox::hold_direct(app, &sender, "assistant", "ordinary")
            .await
            .expect("hold_direct")
            .is_none()
    );
    let rows: i64 = sqlx::query_scalar("select count(*) from assistant_inbox")
        .fetch_one(app.db.read())
        .await
        .expect("inbox count");
    assert_eq!(rows, 0);

    // A capability change with no backlog also does not hold.
    set_assistant_focus_capability(app, false)
        .await
        .expect("disable focus");
    inbox::set_focus(&app.db, "assistant", true)
        .await
        .expect("set_focus");
    assert!(
        inbox::hold_direct(app, &sender, "assistant", "no capability")
            .await
            .expect("hold_direct")
            .is_none()
    );
    set_assistant_focus_capability(app, true)
        .await
        .expect("enable focus");
    inbox::set_focus(&app.db, "assistant", true)
        .await
        .expect("set_focus");

    let timers = &app.timers;
    timers.activate();
    let (any, _) = timers
        .set_report(
            app,
            TimerKind::ReportAny,
            ReportWatch {
                project_id: "project_sender",
                processes: vec!["process_sender".to_owned()],
            },
            patterm_server::timers::WaitOptions {
                owner_process_id: Some("process_assistant".to_owned()),
                body: "callback any".to_owned(),
                max_wait_seconds: None,
                label: None,
            },
        )
        .await
        .expect("set_report any");
    let (all, _) = timers
        .set_report(
            app,
            TimerKind::ReportAll,
            ReportWatch {
                project_id: "project_sender",
                processes: vec!["process_sender".to_owned()],
            },
            patterm_server::timers::WaitOptions {
                owner_process_id: Some("process_assistant".to_owned()),
                body: "callback all".to_owned(),
                max_wait_seconds: None,
                label: None,
            },
        )
        .await
        .expect("set_report all");

    let held = inbox::hold_direct(app, &sender, "assistant", "held body")
        .await
        .expect("hold_direct")
        .expect("held");
    let row: (String, String, Option<String>, String) = sqlx::query_as(
        "select source_scope, title, source_process_id, body from assistant_inbox
         where id = ?",
    )
    .bind(&held.item_id)
    .fetch_one(app.db.read())
    .await
    .expect("held row");
    assert_eq!(row.0, "project:project_sender");
    assert_eq!(row.1, "Message from Sender / Sender");
    assert_eq!(row.2.as_deref(), Some("process_sender"));
    assert_eq!(row.3, "held body");

    let event: (Option<String>, Option<String>, Option<String>, String) = sqlx::query_as(
        "select project_id, session_id, process_id, metadata from timeline_events
         where id = ?",
    )
    .bind(&held.event_id)
    .fetch_one(app.db.read())
    .await
    .expect("held event");
    assert_eq!(event.0.as_deref(), Some("project_sender"));
    assert_eq!(event.1.as_deref(), Some("session_sender"));
    assert_eq!(event.2.as_deref(), Some("process_sender"));
    let metadata: serde_json::Value = serde_json::from_str(&event.3).expect("metadata JSON");
    assert_eq!(metadata["hold_id"], json!(held.item_id));
    assert_eq!(metadata["to_process_id"], json!("process_assistant"));
    assert_eq!(metadata["to_session_id"], json!("session_assistant"));
    assert!(metadata.get("body").is_none(), "{metadata}");
    assert!(!event.3.contains("held body"));

    let sent: Option<String> = sqlx::query_scalar(
        "select id from timeline_events
         where event_type = 'message.sent' and process_id = 'process_sender'
         limit 1",
    )
    .fetch_optional(app.db.read())
    .await
    .expect("sent query");
    assert!(sent.is_none(), "a held message is not counted as sent");

    // The active evaluator sees neither timer satisfied by the held
    // mark, and both keep their pending ownership.
    let taken = timers
        .take_report_callbacks(app, "process_assistant", None)
        .await
        .expect("take callbacks");
    assert!(taken.texts.is_empty(), "{:?}", taken.texts);
    for timer in [&any, &all] {
        let found = timers
            .list()
            .into_iter()
            .find(|held| held.id == timer.id)
            .expect("timer still pending");
        assert_eq!(found.status, TimerStatus::Pending);
        assert_eq!(found.owner_process_id.as_deref(), Some("process_assistant"));
    }

    // A backlog keeps holding after Focus ends, and binds the
    // assistant route current at insert time.
    inbox::set_focus(&app.db, "assistant", false)
        .await
        .expect("clear focus");
    run_sql(
        &app.db,
        "insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
           ('process_assistant_two', 'project_assistant', 'agent', 'Assistant Two', 'running', 'idle', '2026-12-01T00:01:00.000Z', '2026-12-01T00:01:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at) values
           ('session_assistant_two', 'project_assistant', 'process_assistant_two', 'codex', 'assistant', 'assistant', '2026-12-01T00:01:00.000Z')",
    )
    .await
    .expect("assistant two");
    let second = inbox::hold_direct(app, &sender, "assistant", "backlog body")
        .await
        .expect("hold_direct")
        .expect("backlog hold");
    let second_event: (String, String) = sqlx::query_as(
        "select json_extract(metadata, '$.to_process_id'),
           json_extract(metadata, '$.to_session_id')
         from timeline_events where id = ?",
    )
    .bind(&second.event_id)
    .fetch_one(app.db.read())
    .await
    .expect("backlog event");
    assert_eq!(second_event.0, "process_assistant_two");
    assert_eq!(second_event.1, "session_assistant_two");
}

/// A failed mark insert rolls the held row back; invalid, moved and revoked
/// callers/projects fail closed with no row.
#[tokio::test]
async fn focus_direct_hold_rolls_back_and_rejects_stale_provenance() {
    use patterm_server::bots::inbox;
    use patterm_server::mcp::Caller;

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_sender', 'Sender', '/tmp/sender', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
           ('project_assistant', 'Assistant', '/tmp/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
         insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
           ('process_sender', 'project_sender', 'agent', 'Sender', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
           ('process_assistant', 'project_assistant', 'agent', 'Assistant', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, mcp_identity) values
           ('session_sender', 'project_sender', 'process_sender', 'codex', 'child', null, '2026-12-01T00:00:00.000Z', 'identity_sender'),
           ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T00:00:00.000Z', 'identity_assistant')",
    )
    .await
    .expect("fixture");
    inbox::set_focus(&app.db, "assistant", true)
        .await
        .expect("set_focus");
    let sender = Caller::resolve(&app.db, "identity_sender")
        .await
        .expect("sender");
    sqlx::query(
        "create trigger fail_message_held before insert on timeline_events
         when new.event_type = 'message.held'
         begin select raise(abort, 'held mark refused'); end",
    )
    .execute(app.db.write())
    .await
    .expect("trigger");
    assert!(
        inbox::hold_direct(app, &sender, "assistant", "rolled back")
            .await
            .is_err()
    );
    let rows: i64 = sqlx::query_scalar("select count(*) from assistant_inbox")
        .fetch_one(app.db.read())
        .await
        .expect("inbox count");
    assert_eq!(rows, 0, "the row and mark roll back together");
    sqlx::query("drop trigger fail_message_held")
        .execute(app.db.write())
        .await
        .expect("drop trigger");

    let mut wrong_project = sender.clone();
    wrong_project.project_id = "project_missing".to_owned();
    assert!(
        inbox::hold_direct(app, &wrong_project, "assistant", "wrong project")
            .await
            .is_err()
    );
    let mut moved = sender.clone();
    moved.process_id = Some("process_old".to_owned());
    assert!(
        inbox::hold_direct(app, &moved, "assistant", "moved process")
            .await
            .is_err()
    );
    let mut processless = sender.clone();
    processless.process_id = None;
    assert!(
        inbox::hold_direct(app, &processless, "assistant", "no process")
            .await
            .is_err()
    );
    let mut remote = sender.clone();
    remote.process_id = Some("workstation:process_9".to_owned());
    assert!(
        inbox::hold_direct(app, &remote, "assistant", "remote")
            .await
            .is_err()
    );
    let mut self_message = sender.clone();
    self_message.session_id = "session_assistant".to_owned();
    self_message.process_id = Some("process_assistant".to_owned());
    self_message.project_id = "project_assistant".to_owned();
    assert!(
        inbox::hold_direct(app, &self_message, "assistant", "self")
            .await
            .is_err()
    );

    run_sql(&app.db, "delete from projects where id = 'project_sender'")
        .await
        .expect("delete project");
    assert!(
        inbox::hold_direct(app, &sender, "assistant", "revoked")
            .await
            .is_err()
    );
    let rows: i64 = sqlx::query_scalar("select count(*) from assistant_inbox")
        .fetch_one(app.db.read())
        .await
        .expect("inbox count");
    assert_eq!(rows, 0);
}

/// The assistant's message path refuses before any native work while Focus
/// is active or the message is outside its limits; stay_quiet records its
/// mark and resolves only its own finished notice.
#[tokio::test]
async fn assistant_messages_and_stay_quiet_stop_before_native_work() {
    let server = server_with(PORT, None, None).await;
    let root = server._data.path().join("fixture");
    let root = root.to_str().expect("UTF-8 path").to_owned();
    let socket = server._data.path().join("mcp-assistant.sock");
    run_sql(&server.app.db, &mcp_fixture(&root))
        .await
        .expect("fixture");
    run_sql(
        &server.app.db,
        &format!(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('project_assistant', 'Assistant', '{root}/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
             insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, created_at, updated_at) values
               ('process_assistant', 'project_assistant', null, 'agent', 'Assistant', 'running', '{root}/assistant', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z');
             insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, cwd, mcp_identity, display_name) values
               ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T01:00:00.000Z', '{root}/assistant', 'identity-assistant', 'Assistant');
             insert into settings (key, value, updated_at) values
               ('bot.focus.v1:assistant', '{{\"enabled\":true}}', '2026-12-01T01:00:00.000Z');"
        ),
    )
    .await
    .expect("assistant fixture");
    let _mcp =
        patterm_server::mcp::McpSocket::start(&socket, server.app.0.clone()).expect("MCP socket");

    let send = |message: &str, identity: &'static str| {
        let message = message.to_owned();
        let request = json!({
            "tool": "send_message",
            "identity": identity,
            "args": { "target_process_id": "assistant", "message": message },
        });
        let socket = socket.clone();
        async move { mcp_request(&socket, &request).await }
    };

    // Focus is already on, so a direct message is held in the inbox before
    // rate, timer or native work.
    let held = send("hello", "identity-orch").await;
    assert_eq!(held["result"]["delivery"], json!("queued"));
    assert_eq!(
        held["result"]["detail"],
        json!(
            "The assistant is in Focus mode. Your message is held and reaches it when focus ends; do not resend it."
        )
    );

    // A local process written with this host's own prefix is normalised
    // before the assistant/bot lookup, so it reaches the same hold.
    let host = patterm_server::pairing::hosts::identity(&server.app.db)
        .await
        .expect("host identity")
        .name;
    let held = mcp_request(
        &socket,
        &json!({
            "tool": "send_message",
            "identity": "identity-orch",
            "args": {
                "target_process_id": format!("{host}:process_assistant"),
                "message": "hello",
            },
        }),
    )
    .await;
    assert_eq!(held["result"]["delivery"], json!("queued"));
    let queued: i64 = sqlx::query_scalar(
        "select count(*) from assistant_inbox where bot_id = 'assistant' and delivered_at is null",
    )
    .fetch_one(server.app.db.read())
    .await
    .expect("inbox count");
    assert_eq!(queued, 2);

    run_sql(
        &server.app.db,
        "delete from settings where key = 'bot.focus.v1:assistant'",
    )
    .await
    .expect("clear focus");
    let too_long = "x".repeat(8 * 1024 + 1);
    let refused = send(&too_long, "identity-orch").await;
    assert_eq!(
        refused["error"],
        json!(
            "send_message: messages to the assistant are limited to 8 KB; put details in a scratchpad and link it"
        )
    );

    // The assistant cannot message itself.
    let refused = send("hello", "identity-assistant").await;
    assert_eq!(
        refused["error"],
        json!("send_message: the assistant cannot message itself")
    );

    run_sql(
        &server.app.db,
        "update processes set turn_started_at = '2026-12-01T01:30:00.000Z' where id = 'process_10';
         insert into notifications
           (id, project_id, process_id, source, kind, urgency, delivery, audience, title,
            body, created_at, updated_at, dedupe_key)
         values
           ('notification_quiet', 'project_alpha', 'process_10', 'integrated', 'turn_finished',
            'normal', 'in_app', 'user', 'Finished its turn', '',
            '2026-12-01T01:40:00.000Z', '2026-12-01T01:40:00.000Z',
            'integrated:turn_finished')",
    )
    .await
    .expect("notification");

    let quiet = mcp_request(
        &socket,
        &json!({ "tool": "stay_quiet", "identity": "identity-orch", "args": { "reason": "nothing to add" } }),
    )
    .await;
    assert_eq!(quiet["result"], json!({ "ok": true, "quiet": true }));
    let resolved: Option<String> =
        sqlx::query_scalar("select resolved_at from notifications where id = 'notification_quiet'")
            .fetch_one(server.app.db.read())
            .await
            .expect("resolved_at");
    let marked: Option<String> = sqlx::query_scalar(
        "select metadata from timeline_events where event_type = 'bot.stayed_quiet' and process_id = 'process_10' order by created_at desc limit 1",
    )
    .fetch_optional(server.app.db.read())
    .await
    .expect("marked");
    assert!(resolved.is_some(), "the turn's notice was resolved");
    assert_eq!(marked.as_deref(), Some(r#"{"reason":"nothing to add"}"#));
}

/// Held prompts follow only an acknowledged replacement of the same native
/// thread, and never a distinct thread or a session the host hasn't
/// acknowledged.
#[tokio::test]
async fn held_prompts_follow_only_the_acknowledged_same_thread() {
    let server = server(None).await;
    let root = server._data.path().join("held");
    let root = root.to_str().expect("UTF-8 path").to_owned();
    run_sql(
        &server.app.db,
        &format!(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('project_held', 'Held', '{root}', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
             insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, created_at, updated_at) values
               ('p_old', 'project_held', null, 'agent', 'Old', 'exited', '{root}', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z'),
               ('p_new', 'project_held', null, 'agent', 'New', 'running', '{root}', '2026-12-01T02:00:00.000Z', '2026-12-01T02:00:00.000Z'),
               ('p_dist', 'project_held', null, 'agent', 'Distinct', 'exited', '{root}', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z'),
               ('p_pre', 'project_held', null, 'agent', 'Prestart', 'running', '{root}', '2026-12-01T03:00:00.000Z', '2026-12-01T03:00:00.000Z'),
               ('p_old_pre', 'project_held', null, 'agent', 'Old prestart', 'exited', '{root}', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z');
             insert into sessions (id, project_id, process_id, harness, interface_mode, session_role, bot_id,
               started_at, cwd, resume_id, exited_at, runtime_state) values
               ('s_old', 'project_held', 'p_old', 'codex', 'integrated', 'assistant', 'assistant',
                '2026-12-01T01:00:00.000Z', '{root}', 'thread_a', '2026-12-01T01:10:00.000Z', '{{\"hostKind\":\"harness\"}}'),
               ('s_new', 'project_held', 'p_new', 'codex', 'integrated', 'assistant', 'assistant',
                '2026-12-01T02:00:00.000Z', '{root}', 'thread_a', null, '{{\"hostKind\":\"harness\"}}'),
               ('s_dist', 'project_held', 'p_dist', 'codex', 'integrated', 'assistant', 'assistant',
                '2026-12-01T01:00:00.000Z', '{root}', 'thread_b', '2026-12-01T01:10:00.000Z', '{{\"hostKind\":\"harness\"}}'),
               ('s_pre', 'project_held', 'p_pre', 'codex', 'integrated', 'assistant', 'assistant',
                '2026-12-01T03:00:00.000Z', '{root}', 'thread_c', null, '{{}}'),
               ('s_old_pre', 'project_held', 'p_old_pre', 'codex', 'integrated', 'assistant', 'assistant',
                '2026-12-01T01:00:00.000Z', '{root}', 'thread_c', '2026-12-01T01:10:00.000Z', '{{\"hostKind\":\"harness\"}}');
             insert into integrated_held_prompts
               (process_id, message_id, payload, payload_hash, turn_kind, state, created_at) values
               ('p_old', 'msg_held', '{{\"text\":\"held\"}}', 'h1', 'review', 'held', '2026-12-01T01:05:00.000Z'),
               ('p_dist', 'msg_dist', '{{\"text\":\"distinct\"}}', 'h2', 'review', 'held', '2026-12-01T01:05:00.000Z'),
               ('p_old_pre', 'msg_pre', '{{\"text\":\"prestart\"}}', 'h3', 'review', 'held', '2026-12-01T01:05:00.000Z');
             insert into integrated_submissions
               (process_id, message_id, payload_hash, state, created_at) values
               ('p_old', 'msg_held', 'h1', 'accepted', '2026-12-01T01:05:00.000Z');"
        ),
    )
    .await
    .expect("fixture");
    server
        .app
        .agents
        .adopt_held(&server.app, "s_new", "p_new")
        .await
        .expect("adopt");
    server
        .app
        .agents
        .adopt_held(&server.app, "s_pre", "p_pre")
        .await
        .expect("adopt");
    let owners: Vec<(String, String)> = sqlx::query_as(
        "select message_id, process_id from integrated_held_prompts
         where message_id in ('msg_held', 'msg_dist', 'msg_pre') order by message_id",
    )
    .fetch_all(server.app.db.read())
    .await
    .expect("held owners");
    assert_eq!(
        owners,
        vec![
            ("msg_dist".to_owned(), "p_dist".to_owned()),
            ("msg_held".to_owned(), "p_new".to_owned()),
            ("msg_pre".to_owned(), "p_old_pre".to_owned()),
        ]
    );
    let submission_owner: Option<String> = sqlx::query_scalar(
        "select process_id from integrated_submissions where message_id = 'msg_held'",
    )
    .fetch_optional(server.app.db.read())
    .await
    .expect("submission owner");
    assert_eq!(submission_owner.as_deref(), Some("p_new"));
}

async fn save_helper_purview(app: &App, project_ids: &[&str]) -> AppResult<()> {
    use patterm_protocol::bots::BotPurview;
    use patterm_server::bots::settings;

    let current = settings::read(&app.db).await?;
    let assistant = current
        .bots
        .iter()
        .find(|bot| bot.id == "assistant")
        .cloned()
        .expect("the assistant is configured");
    let mut helper = current
        .bots
        .iter()
        .find(|bot| bot.id == "helper")
        .cloned()
        .unwrap_or_else(|| {
            let mut helper = assistant.clone();
            helper.id = "helper".to_owned();
            helper.name = "Helper".to_owned();
            helper
        });
    helper.enabled = true;
    helper.focus = true;
    helper.purview = BotPurview::Projects {
        project_ids: project_ids.iter().map(|id| (*id).to_owned()).collect(),
    };
    let mut bots = current.bots.clone();
    if let Some(index) = bots.iter().position(|bot| bot.id == "helper") {
        bots[index] = helper;
    } else {
        bots.push(helper);
    }
    settings::update(app, &json!({ "bots": bots })).await?;
    Ok(())
}

async fn set_assistant_focus_capability(app: &App, enabled: bool) -> AppResult<()> {
    use patterm_server::bots::settings;
    let current = settings::read(&app.db).await?;
    let mut value = serde_json::to_value(&current)?;
    if let Some(bots) = value["bots"].as_array_mut() {
        for bot in bots {
            if bot["id"] == json!("assistant") {
                bot["focus"] = json!(enabled);
            }
        }
    }
    settings::update(app, &value).await?;
    Ok(())
}

/// A configured bot narrowed from projects A+B to A loses B from the scoped
/// count, page and guarded dispatch payload after its rows are claimed.
#[tokio::test]
async fn focus_dispatch_rechecks_bot_purview_after_claim() {
    use patterm_server::bots::inbox::{self, Input, Kind};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
           ('project_b', 'B', '/tmp/b', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
         insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
           ('process_helper', 'project_a', 'agent', 'Helper', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, runtime_state) values
           ('session_helper', 'project_a', 'process_helper', 'codex', 'bot', 'helper', '2026-12-01T00:00:00.000Z', '{\"hostKind\":\"harness\"}')",
    )
    .await
    .expect("fixture");
    save_helper_purview(app, &["project_a", "project_b"])
        .await
        .expect("purview");
    inbox::set_focus(&app.db, "helper", true)
        .await
        .expect("set_focus");
    let item = |scope: &str, body: &str| Input {
        kind: Kind::AgentMessage,
        source_process_id: None,
        source_scope: scope.to_owned(),
        source_scopes: Vec::new(),
        title: String::new(),
        body: body.to_owned(),
        dedupe_key: Some(body.to_owned()),
    };
    assert!(
        inbox::hold_for(
            &app.db,
            "helper",
            item("project:project_a", "project A body")
        )
        .await
        .expect("hold A")
    );
    assert!(
        inbox::hold_for(
            &app.db,
            "helper",
            item("project:project_b", "project B body")
        )
        .await
        .expect("hold B")
    );
    let claim = inbox::claim(&app.db, "helper")
        .await
        .expect("claim")
        .expect("claim");
    let target = inbox::Target {
        process_id: "process_helper".to_owned(),
        session_id: "session_helper".to_owned(),
    };
    save_helper_purview(app, &["project_a"])
        .await
        .expect("narrow purview");
    inbox::set_focus(&app.db, "helper", false)
        .await
        .expect("clear focus");

    let listed = inbox::list(&app.db, "helper", None, 20, 0)
        .await
        .expect("list");
    assert_eq!(listed.total, 1);
    assert_eq!(
        listed.items[0].source_scope.as_deref(),
        Some("project:project_a")
    );
    let paged = inbox::list(&app.db, "helper", None, 1, 1)
        .await
        .expect("paged");
    assert_eq!(paged.total, 1);
    assert!(paged.items.is_empty());
    let count_only = inbox::list(&app.db, "helper", None, 0, 0)
        .await
        .expect("count_only");
    assert_eq!(count_only.total, 1);
    assert!(count_only.items.is_empty());

    let payload = inbox::begin_dispatch(&app.db, "helper", &target, &claim.digest_id)
        .await
        .expect("dispatch")
        .expect("dispatch payload");
    assert_eq!(payload.session_id, "session_helper");
    assert_eq!(payload.items.len(), 1);
    assert_eq!(
        payload.items[0].source_scope.as_deref(),
        Some("project:project_a")
    );
    assert_eq!(payload.items[0].body, "project A body");
}

/// A capability revocation after the consent read cannot admit an empty
/// backlog, while an existing backlog still holds as the intentional
/// exception.
#[tokio::test]
async fn focus_hold_rechecks_capability_in_the_writer() {
    use patterm_server::bots::inbox::{self, Input, Kind};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace')",
    )
    .await
    .expect("project");
    let item = |body: &str, key: &str| Input {
        kind: Kind::AgentMessage,
        source_process_id: None,
        source_scope: "project:project_a".to_owned(),
        source_scopes: Vec::new(),
        title: String::new(),
        body: body.to_owned(),
        dedupe_key: Some(key.to_owned()),
    };
    inbox::set_focus(&app.db, "assistant", true)
        .await
        .expect("set_focus");
    assert!(
        inbox::hold_for(&app.db, "assistant", item("first", "first"))
            .await
            .expect("hold first")
    );
    set_assistant_focus_capability(app, false)
        .await
        .expect("disable capability");
    assert!(
        inbox::hold_for(&app.db, "assistant", item("backlog", "backlog"))
            .await
            .expect("hold backlog"),
        "an existing backlog is the intentional exception"
    );
    let claim = inbox::claim(&app.db, "assistant")
        .await
        .expect("claim")
        .expect("claim");
    inbox::confirm(
        &app.db,
        "assistant",
        &claim.digest_id,
        inbox::Delivery::Delivered,
    )
    .await
    .expect("confirm");
    assert!(
        !inbox::hold_for(&app.db, "assistant", item("empty", "empty"))
            .await
            .expect("hold empty"),
        "an empty backlog with capability revoked does not admit"
    );
    set_assistant_focus_capability(app, true)
        .await
        .expect("enable capability");
    assert!(
        inbox::hold_for(&app.db, "assistant", item("allowed", "allowed"))
            .await
            .expect("hold allowed")
    );
}

/// Focus controls are limited to the owner and the bot itself, require the
/// bot's capability when enabling, still allow turning off after a
/// capability change, and stay unexposed in this gated pin.
#[tokio::test]
async fn focus_control_requires_owner_or_self_and_capability() {
    use patterm_server::bots::inbox::{self, FocusAuthority};

    let server = server(None).await;
    let app = &server.app;
    set_assistant_focus_capability(app, false)
        .await
        .expect("disable capability");
    assert!(
        inbox::set_focus_as(&app.db, "assistant", true, FocusAuthority::Owner)
            .await
            .is_err(),
        "enabling needs the bot's Focus capability"
    );
    assert!(
        !inbox::focus(&app.db, "assistant")
            .await
            .expect("focus")
            .enabled
    );

    set_assistant_focus_capability(app, true)
        .await
        .expect("enable capability");
    assert!(
        inbox::set_focus_as(&app.db, "assistant", true, FocusAuthority::Owner)
            .await
            .expect("enable by owner")
            .enabled
    );
    assert!(
        !inbox::set_focus_as(
            &app.db,
            "assistant",
            false,
            FocusAuthority::Assistant("assistant"),
        )
        .await
        .expect("disable by assistant")
        .enabled
    );
    assert!(
        inbox::set_focus_as(&app.db, "assistant", true, FocusAuthority::Bot("helper"))
            .await
            .is_err(),
        "a different bot cannot change the assistant"
    );

    save_helper_purview(app, &["project_a"])
        .await
        .expect("save helper");
    assert!(
        inbox::set_focus_as(
            &app.db,
            "helper",
            true,
            FocusAuthority::Assistant("assistant"),
        )
        .await
        .is_err(),
        "the assistant is not the owner of another bot"
    );
    assert!(
        inbox::set_focus_as(&app.db, "helper", true, FocusAuthority::Bot("helper"))
            .await
            .expect("enable by helper")
            .enabled
    );
    assert!(
        !inbox::set_focus_as(&app.db, "helper", false, FocusAuthority::Owner)
            .await
            .expect("disable by owner")
            .enabled
    );

    inbox::set_focus_as(&app.db, "assistant", true, FocusAuthority::Owner)
        .await
        .expect("enable");
    set_assistant_focus_capability(app, false)
        .await
        .expect("disable capability");
    assert!(
        !inbox::set_focus_as(&app.db, "assistant", false, FocusAuthority::Owner)
            .await
            .expect("disable after capability revoked")
            .enabled,
        "turning off is allowed after capability is revoked"
    );
}

/// An empty string is a valid pending dedupe key, so recovery must fold a
/// newer repeat under it rather than trip the pending unique index.
#[tokio::test]
async fn focus_inbox_empty_dedupe_key_recovers() {
    use patterm_server::bots::inbox::{self, Input, Kind};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace')",
    )
    .await
    .expect("project");
    inbox::set_focus(&app.db, "assistant", true)
        .await
        .expect("set_focus");
    let item = |body: &str| Input {
        kind: Kind::AgentMessage,
        source_process_id: None,
        source_scope: "project:project_a".to_owned(),
        source_scopes: Vec::new(),
        title: String::new(),
        body: body.to_owned(),
        dedupe_key: Some(String::new()),
    };
    assert!(
        inbox::hold_for(&app.db, "assistant", item("old"))
            .await
            .expect("hold old")
    );
    inbox::claim(&app.db, "assistant")
        .await
        .expect("claim")
        .expect("claim");
    assert!(
        inbox::hold_for(&app.db, "assistant", item("newer"))
            .await
            .expect("hold newer")
    );
    let recovered = inbox::recover(&app.db).await.expect("recover");
    assert_eq!(recovered.released, 1);
    let waiting = inbox::list(&app.db, "assistant", None, 20, 0)
        .await
        .expect("list");
    assert_eq!(waiting.total, 1);
    assert_eq!(waiting.items[0].occurrences, 2);
    assert_eq!(waiting.items[0].body, "newer");
    assert!(waiting.items[0].digest_id.is_none());
}

/// The Focus inbox keeps scope with each item, dedupes only within one
/// scope, releases a pre-dispatch claim, and settles an interrupted dispatch
/// as uncertain rather than sending it again.
#[tokio::test]
async fn focus_inbox_state_claims_and_recovery() {
    use patterm_server::bots::inbox::{self, Delivery, Input, Kind};

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
           ('project_b', 'B', '/tmp/b', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
           ('project_c', 'C', '/tmp/c', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
           ('project_assistant', 'Assistant', '/tmp/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
         insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
           ('process_assistant', 'project_assistant', 'agent', 'Assistant', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, runtime_state) values
           ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T00:00:00.000Z', '{\"hostKind\":\"harness\"}')",
    )
    .await
    .expect("fixture");
    let target = inbox::Target {
        process_id: "process_assistant".to_owned(),
        session_id: "session_assistant".to_owned(),
    };
    let raw = || async {
        let count: i64 = sqlx::query_scalar(
            "select count(*) from assistant_inbox
             where bot_id = 'assistant' and delivered_at is null",
        )
        .fetch_one(app.db.read())
        .await
        .expect("count");
        count
    };
    assert!(
        !inbox::focus(&app.db, "assistant")
            .await
            .expect("focus")
            .enabled
    );
    inbox::set_focus(&app.db, "assistant", true)
        .await
        .expect("set_focus");
    assert!(
        inbox::focus(&app.db, "assistant")
            .await
            .expect("focus")
            .enabled
    );

    let item = |scope: &str, body: &str, key: &str| Input {
        kind: Kind::AgentMessage,
        source_process_id: Some("process_sender".to_owned()),
        source_scope: scope.to_owned(),
        source_scopes: Vec::new(),
        title: "Message".to_owned(),
        body: body.to_owned(),
        dedupe_key: Some(key.to_owned()),
    };
    assert!(
        inbox::hold_for(
            &app.db,
            "assistant",
            item("project:project_a", "first", "shared"),
        )
        .await
        .expect("hold")
    );
    assert!(
        inbox::hold_for(
            &app.db,
            "assistant",
            item("project:project_a", "second", "shared"),
        )
        .await
        .expect("hold")
    );
    assert!(
        inbox::hold_for(
            &app.db,
            "assistant",
            item("project:project_b", "other", "shared"),
        )
        .await
        .expect("hold")
    );
    assert!(
        inbox::hold_for(
            &app.db,
            "assistant",
            item("project:project_c", "third", "third"),
        )
        .await
        .expect("hold")
    );
    assert!(
        inbox::hold_for(
            &app.db,
            "assistant",
            item("project:missing", "gone", "missing"),
        )
        .await
        .is_err(),
        "a missing project scope fails closed"
    );
    assert_eq!(raw().await, 3);

    // Revocation before claim drops C from the scoped count/page.
    run_sql(&app.db, "delete from projects where id = 'project_c'")
        .await
        .expect("delete project_c");
    let listed = inbox::list(&app.db, "assistant", None, 20, 0)
        .await
        .expect("list");
    assert_eq!(listed.total, 2);
    assert_eq!(
        listed.items[0].source_scope.as_deref(),
        Some("project:project_a")
    );
    assert_eq!(
        listed.items[0].occurrences, 2,
        "same-scope repeats coalesce"
    );
    assert_eq!(
        listed.items[1].source_scope.as_deref(),
        Some("project:project_b")
    );
    assert_ne!(
        listed.items[0].id, listed.items[1].id,
        "scopes dedupe apart"
    );

    let paged = inbox::list(&app.db, "assistant", None, 1, 1)
        .await
        .expect("paged");
    assert_eq!(paged.total, 2);
    assert_eq!(paged.items.len(), 1, "the page is bounded after filtering");
    assert_eq!(raw().await, 3, "raw rows remain");

    let claim = inbox::claim(&app.db, "assistant")
        .await
        .expect("claim")
        .expect("claim");
    assert!(!claim.digest_id.is_empty());
    // Revocation after claim: the digest page hides B, and dispatch
    // later deletes it from the same claim.
    run_sql(&app.db, "delete from projects where id = 'project_b'")
        .await
        .expect("delete project_b");
    let revoked = inbox::list(&app.db, "assistant", None, 20, 0)
        .await
        .expect("revoked");
    assert_eq!(revoked.total, 1, "only A remains in purview");
    let digest_page = inbox::list(&app.db, "assistant", Some(&claim.digest_id), 20, 0)
        .await
        .expect("digest_page");
    assert_eq!(digest_page.total, 1);
    assert!(
        inbox::claim(&app.db, "assistant")
            .await
            .expect("claim")
            .is_none(),
        "one in-flight digest at a time"
    );
    // The fence is bound to this exact live session. An arbitrary
    // process, an older session, a session without the host's
    // acknowledgement, and a newer session that is not running are
    // all refused without starting the digest.
    let wrong_process = inbox::Target {
        process_id: "process_other".to_owned(),
        session_id: "session_assistant".to_owned(),
    };
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &wrong_process, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_none()
    );
    let wrong_session = inbox::Target {
        process_id: "process_assistant".to_owned(),
        session_id: "session_other".to_owned(),
    };
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &wrong_session, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_none()
    );
    run_sql(
        &app.db,
        "insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
           ('process_older', 'project_assistant', 'agent', 'Older', 'running', '2026-11-01T00:00:00.000Z', '2026-11-01T00:00:00.000Z'),
           ('process_newer', 'project_assistant', 'agent', 'Newer', 'exited', '2026-12-02T00:00:00.000Z', '2026-12-02T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, runtime_state) values
           ('session_older', 'project_assistant', 'process_older', 'codex', 'assistant', 'assistant', '2026-11-01T00:00:00.000Z', '{\"hostKind\":\"harness\"}'),
           ('session_newer', 'project_assistant', 'process_newer', 'codex', 'assistant', 'assistant', '2026-12-02T00:00:00.000Z', '{\"hostKind\":\"harness\"}')",
    )
    .await
    .expect("sessions");
    let older = inbox::Target {
        process_id: "process_older".to_owned(),
        session_id: "session_older".to_owned(),
    };
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &older, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_none(),
        "an older live session is not the current route"
    );
    run_sql(
        &app.db,
        "update sessions set runtime_state = '{}' where id = 'session_assistant'",
    )
    .await
    .expect("clear hostKind");
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &target, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_none(),
        "a session without the host acknowledgement is not admitted"
    );
    run_sql(
        &app.db,
        "update sessions set runtime_state = '{\"hostKind\":\"harness\",\"hibernatedAt\":\"2026-12-02T00:00:00.000Z\"}' where id = 'session_assistant'",
    )
    .await
    .expect("hibernate");
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &target, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_none(),
        "a still-hibernated session is not admitted"
    );
    run_sql(
        &app.db,
        "update sessions set runtime_state = '{\"hostKind\":\"harness\"}' where id = 'session_assistant'",
    )
    .await
    .expect("wake");
    // Focus turning on between claim and dispatch blocks admission
    // without starting the digest.
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &target, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_none()
    );
    inbox::set_focus(&app.db, "assistant", false)
        .await
        .expect("clear focus");
    let digest = inbox::list(&app.db, "assistant", Some(&claim.digest_id), 20, 0)
        .await
        .expect("digest");
    assert_eq!(
        digest.total, 1,
        "the revoked row is absent from the digest page"
    );
    assert_eq!(
        digest.items[0].source_scope.as_deref(),
        Some("project:project_a")
    );

    // A scoped repeat arrives while the old item is claimed. Recovery
    // folds it through release, and the backlog exception still
    // admits it with Focus off.
    assert!(
        inbox::hold_for(
            &app.db,
            "assistant",
            item("project:project_a", "newer", "shared"),
        )
        .await
        .expect("hold newer")
    );
    let recovered = inbox::recover(&app.db).await.expect("recover");
    assert_eq!(recovered.released, 3);
    assert_eq!(raw().await, 3);
    let waiting = inbox::list(&app.db, "assistant", None, 20, 0)
        .await
        .expect("list");
    assert_eq!(waiting.total, 1);
    assert_eq!(waiting.items[0].occurrences, 3);
    assert_eq!(waiting.items[0].body, "newer");
    assert!(waiting.items[0].digest_id.is_none());
    assert!(waiting.items[0].dispatch_started_at.is_none());
    assert!(waiting.items[0].delivery.is_none());

    let claim = inbox::claim(&app.db, "assistant")
        .await
        .expect("claim")
        .expect("claim");
    let payload = inbox::begin_dispatch(&app.db, "assistant", &target, &claim.digest_id)
        .await
        .expect("begin_dispatch")
        .expect("dispatch payload");
    assert_eq!(payload.session_id, "session_assistant");
    assert_eq!(payload.items.len(), 1);
    assert_eq!(
        payload.items[0].source_scope.as_deref(),
        Some("project:project_a")
    );
    assert!(payload.items[0].dispatch_started_at.is_some());
    assert!(payload.items[0].delivery.is_none());
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &target, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_none(),
        "a second start marker is refused"
    );
    let recovered = inbox::recover(&app.db).await.expect("recover");
    assert_eq!(recovered.uncertain, 1);
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &target, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_none(),
        "a settled uncertain digest is not dispatchable"
    );

    // An explicit uncertain is settled too.
    inbox::set_focus(&app.db, "assistant", true)
        .await
        .expect("set_focus");
    assert!(
        inbox::hold_for(
            &app.db,
            "assistant",
            item("project:project_a", "explicit", "explicit"),
        )
        .await
        .expect("hold explicit")
    );
    inbox::set_focus(&app.db, "assistant", false)
        .await
        .expect("clear focus");
    let claim = inbox::claim(&app.db, "assistant")
        .await
        .expect("claim")
        .expect("claim");
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &target, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_some()
    );
    inbox::confirm(&app.db, "assistant", &claim.digest_id, Delivery::Uncertain)
        .await
        .expect("confirm");
    let recovered = inbox::recover(&app.db).await.expect("recover");
    assert_eq!(recovered.uncertain, 0);
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &target, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_none()
    );

    // A definitive refusal releases the claim and clears its marker.
    inbox::set_focus(&app.db, "assistant", true)
        .await
        .expect("set_focus");
    assert!(
        inbox::hold_for(
            &app.db,
            "assistant",
            item("project:project_a", "retry", "retry"),
        )
        .await
        .expect("hold retry")
    );
    inbox::set_focus(&app.db, "assistant", false)
        .await
        .expect("clear focus");
    let claim = inbox::claim(&app.db, "assistant")
        .await
        .expect("claim")
        .expect("claim");
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &target, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_some()
    );
    assert_eq!(
        inbox::release(&app.db, "assistant", &claim.digest_id)
            .await
            .expect("release"),
        1
    );
    let claim = inbox::claim(&app.db, "assistant")
        .await
        .expect("reclaim")
        .expect("reclaim");
    assert!(
        inbox::begin_dispatch(&app.db, "assistant", &target, &claim.digest_id)
            .await
            .expect("begin_dispatch")
            .is_some(),
        "release cleared the dispatch marker"
    );
    inbox::release(&app.db, "assistant", &claim.digest_id)
        .await
        .expect("release");

    inbox::set_focus(&app.db, "assistant", false)
        .await
        .expect("clear focus");
    assert!(
        !inbox::focus(&app.db, "assistant")
            .await
            .expect("focus")
            .enabled
    );
}

/// The server's OpenCode pending-prompt table keeps ordinary tracked text
/// but never a Focus body: the host sends no tracked entry for a relayed
/// Focus prompt, and an empty list clears an older mirror.
#[tokio::test]
async fn opencode_pending_prompts_keep_only_ordinary_mirrors() {
    use patterm_server::agents::opencode;

    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_opencode', 'OpenCode', '/tmp/opencode', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
         insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
           ('process_opencode', 'project_opencode', 'agent', 'OpenCode', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, started_at, resume_id) values
           ('session_opencode', 'project_opencode', 'process_opencode', 'opencode', 'child', '2026-12-01T00:00:00.000Z', 'native_opencode')",
    )
    .await
    .expect("fixture");
    let ordinary = json!([
        {
            "message_id": "msg_pending",
            "text": "ordinary pending body",
            "files": 0,
            "state": "pending",
            "created_at": "2026-12-01T00:00:00.000Z",
        },
        {
            "message_id": "msg_uncertain",
            "text": "ordinary uncertain body",
            "files": 1,
            "state": "uncertain",
            "created_at": "2026-12-01T00:00:01.000Z",
        },
    ]);
    opencode::save(&app.db, "session_opencode", ordinary.clone())
        .await
        .expect("save");
    let restored = opencode::tracked(&app.db, "native_opencode")
        .await
        .expect("tracked");
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].message_id, "msg_pending");
    assert_eq!(restored[0].text, "ordinary pending body");
    assert_eq!(restored[1].message_id, "msg_uncertain");
    assert_eq!(restored[1].text, "ordinary uncertain body");

    // A Focus prompt reports no tracked entry of its own, so the
    // host's saved list is the same ordinary set, not an empty
    // replacement. Saving it must keep both ordinary mirrors and
    // drop a historical leaked Focus body.
    run_sql(
        &app.db,
        "insert into opencode_pending_prompts
           (session_id, message_id, process_id, text, files, state, created_at)
         values ('native_opencode', 'msg_leaked', 'process_opencode',
           'scoped focus body', 0, 'pending', '2026-12-01T00:00:02.000Z')",
    )
    .await
    .expect("leak");
    opencode::save(&app.db, "session_opencode", ordinary)
        .await
        .expect("save");
    let restored = opencode::tracked(&app.db, "native_opencode")
        .await
        .expect("tracked");
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].message_id, "msg_pending");
    assert_eq!(restored[1].message_id, "msg_uncertain");
    let leaked: Option<String> =
        sqlx::query_scalar("select text from opencode_pending_prompts where text like '%focus%'")
            .fetch_optional(app.db.read())
            .await
            .expect("leaked query");
    assert!(leaked.is_none());
}

/// Status labels as Settings and an agent's menu use them, and keyword
/// search over the timeline events they write and the sessions a rebuild
/// indexes.
#[tokio::test]
async fn status_labels_and_search_round_trip() {
    use patterm_server::status_labels::{self, Source};
    let server = server(None).await;
    let app = &server.app;
    {
        let get = |path: String| app.get(&path).header("host", HOST);
        let post = |path: &'static str, body: serde_json::Value| {
            app.post(path)
                .header("host", HOST)
                .header("origin", ORIGIN)
                .json(body)
        };
        let ids = |body: &serde_json::Value| -> Vec<String> {
            body["labels"]
                .as_array()
                .expect("labels")
                .iter()
                .map(|label| label["id"].as_str().expect("id").to_owned())
                .collect()
        };
        let defaults = get("/api/settings/status-labels".into())
            .await
            .assert_ok()
            .json();
        assert_eq!(
            ids(&defaults),
            [
                "waiting-for-review",
                "waiting-on-ci",
                "blocked",
                "needs-input",
                "ready-to-merge"
            ]
        );

        // Adding trims and takes an ID from the name; an ID edits.
        let added = post(
            "/api/settings/status-labels",
            json!({ "id": null, "name": " Deploying! ", "color": "teal" }),
        )
        .await
        .assert_ok()
        .json();
        assert_eq!(
            added["labels"][5],
            json!({ "id": "deploying", "name": "Deploying!", "color": "teal", "description": "", "createdBy": "user" })
        );
        post(
            "/api/settings/status-labels",
            json!({ "id": null, "name": "BLOCKED", "color": "red" }),
        )
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "message": "There is already a label called BLOCKED." }));
        post(
            "/api/settings/status-labels",
            json!({ "id": "gone", "name": "Gone", "color": "red" }),
        )
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "message": "This label was deleted." }));
        post(
            "/api/settings/status-labels",
            json!({ "name": "Wrong", "color": "magenta" }),
        )
        .await
        .assert_status(422);
        post("/api/settings/status-labels", json!({ "id": "deploying", "name": "Shipping", "color": "teal", "description": "Releasing." }))
            .await
            .assert_ok();

        run_sql(
            &app.db,
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('project_alpha', 'Alpha', '/tmp/alpha', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
             insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
               ('process_1', 'project_alpha', 'agent', 'Agent', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
               ('process_2', 'project_alpha', 'command', 'shell', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
             insert into sessions (id, project_id, process_id, harness, session_role, started_at, last_title) values
               ('session_1', 'project_alpha', 'process_1', 'codex', 'orchestrator', '2026-12-01T00:00:00.000Z', 'Refactoring the frobnicator')",
        )
        .await
        .expect("fixture");
        let put = |path: &'static str, body: serde_json::Value| {
            app.put(path)
                .header("host", HOST)
                .header("origin", ORIGIN)
                .json(body)
        };
        put(
            "/api/processes/process_1/status-label",
            json!({ "label": "shipping" }),
        )
        .await
        .assert_ok()
        .assert_exact_json(
            json!({ "label": { "id": "deploying", "name": "Shipping", "color": "teal" } }),
        );
        put(
            "/api/processes/process_2/status-label",
            json!({ "label": "shipping" }),
        )
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "message": "Only an agent can have a status label" }));
        let pin = async || {
            sqlx::query_as::<_, (Option<String>, Option<String>)>(
                "select status_label_id, status_label_set_by from processes where id = 'process_1'",
            )
            .fetch_one(app.db.read())
            .await
            .expect("pin")
        };
        assert_eq!(
            pin().await,
            (Some("deploying".to_owned()), Some("user".to_owned()))
        );

        // The owner's message clears only an agent's own label.
        status_labels::user_input(app, "process_1")
            .await
            .expect("user input");
        assert_eq!(pin().await.0.as_deref(), Some("deploying"));
        status_labels::set(app, "process_1", Some("Blocked"), Source::Agent)
            .await
            .expect("set");
        status_labels::user_input(app, "process_1")
            .await
            .expect("user input");
        assert_eq!(pin().await, (None, None));

        // Timeline events are indexed as they're written.
        let found = get("/api/search?query=Shipping&kinds=timeline".into())
            .await
            .assert_ok()
            .json();
        assert_eq!(found["results"][0]["title"], json!("agent.status_set"));
        assert_eq!(
            found["results"][0]["target"],
            json!({ "project_id": "project_alpha", "tab": "timeline", "terminal_process_id": null })
        );
        assert_eq!(
            found["groups"]["timeline"].as_array().map(Vec::len),
            Some(1)
        );
        get("/api/search?query=Shipping&limit=0".into())
            .await
            .assert_status(422);

        // Sessions written before the index existed join on a rebuild.
        let before = get("/api/search?query=frobnicator".into())
            .await
            .assert_ok()
            .json();
        assert_eq!(before["results"], json!([]));
        patterm_server::search::rebuild_index(&app.db)
            .await
            .expect("rebuild");
        let after = get("/api/search?query=frobnicator&project_id=project_alpha".into())
            .await
            .assert_ok()
            .json();
        assert_eq!(after["results"][0]["owner_id"], json!("session_1"));
        assert_eq!(
            after["results"][0]["target"]["terminal_process_id"],
            json!("process_1")
        );
        assert!(
            !patterm_server::search::ensure_index(&app.db)
                .await
                .expect("ensure"),
            "the version is current"
        );

        // Deleting a label unpins it.
        put(
            "/api/processes/process_1/status-label",
            json!({ "label": "deploying" }),
        )
        .await
        .assert_ok();
        let deleted = app
            .delete("/api/settings/status-labels/deploying")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .await
            .assert_ok()
            .json();
        assert_eq!(ids(&deleted), ids(&defaults));
        assert_eq!(pin().await, (None, None));
    }
}

#[tokio::test]
async fn agent_browsers_answer_before_they_start_and_unpack_chrome_safely() {
    let server = server(None).await;
    let app = &server.app;
    run_sql(
        &app.db,
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_alpha', 'Alpha', '/tmp/alpha', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
         insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
           ('process_1', 'project_alpha', 'agent', 'Agent', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, started_at) values
           ('session_1', 'project_alpha', 'process_1', 'codex', 'orchestrator', '2026-12-01T00:00:00.000Z')",
    )
    .await
    .expect("fixture");
    let get = |path: &'static str| app.get(path).header("host", HOST);
    get("/api/browser/process_1/state")
        .await
        .assert_ok()
        .assert_exact_json(json!({
            "running": false,
            "headed": false,
            "version": null,
            "install": { "status": "absent" },
            "tabs": [],
            "activeTargetId": null,
            "help": null
        }));
    get("/api/browser/process_1/frame?after=7&wait_ms=0")
        .await
        .assert_ok()
        .assert_exact_json(json!({ "seq": 7, "data": null }));
    get("/api/browser/process_1/frame?wait_ms=25001")
        .await
        .assert_status(422);
    get("/api/browser/process_9/state")
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "message": "That agent is not running" }));

    // An archive entry may not climb out of the folder Chrome unpacks into.
    use std::io::Write as _;
    let scratch = tempfile::tempdir().expect("scratch");
    let pack = |entries: &[&str]| {
        let path = scratch.path().join("chrome.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).expect("zip"));
        for name in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .expect("entry");
            zip.write_all(b"chrome").expect("write");
        }
        zip.finish().expect("finish");
        path
    };
    let into = scratch.path().join("out");
    let archive = pack(&["chrome-linux64/chrome", "chrome-linux64/locales/en-GB.pak"]);
    patterm_server::browser::chrome::extract_zip(&archive, &into).expect("extract");
    assert_eq!(
        std::fs::read(into.join("chrome-linux64/locales/en-GB.pak")).expect("unpacked"),
        b"chrome"
    );
    let archive = pack(&["chrome-linux64/chrome", "../escaped"]);
    assert!(
        patterm_server::browser::chrome::extract_zip(&archive, &scratch.path().join("bad"))
            .is_err()
    );
    assert!(!scratch.path().join("escaped").exists());
}

#[tokio::test]
async fn bot_chat_send_chat_message_and_messages_pagination() {
    use patterm_protocol::bots::{BotMessageChannel, BotMessageRole};
    use patterm_protocol::mcp::CORE_TOOLS;
    use patterm_server::bots::messages as bot_messages;
    use patterm_server::mcp::Caller;

    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-bot-chat-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    let socket = server._data.path().join("mcp.sock");

    let avatars = r#"{"kind":"mark","look":{"color":"graphite","shape":"circle","finish":"soft","marking":"none","eyes":"sparkle","mouth":"smile","cheeks":false,"hat":"none","accent":"violet","idle":"blink"}}"#;
    let setup_sql = format!(
        "{}
         insert or ignore into projects (id, name, path, created_at, updated_at, kind) values
           ('project_assistant', 'Assistant', '{root}/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
         insert into settings (key, value, updated_at) values (
           'bots.v1',
           '{{\"bots\":[
             {{\"id\":\"assistant\",\"name\":\"Assistant\",\"avatar\":{avatars},\"purview\":{{\"kind\":\"all\"}},\"enabled\":true,\"focus\":true}},
             {{\"id\":\"helper\",\"name\":\"Helper\",\"avatar\":{avatars},\"purview\":{{\"kind\":\"all\"}},\"enabled\":true}}
           ]}}',
           '2026-12-01T00:00:00.000Z'
         ) on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at;
         insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, created_at, updated_at) values
           ('process_bot_asst', 'project_assistant', null, 'agent', 'Assistant', 'running', '{root}/assistant', '2026-12-01T01:00:05.000Z', '2026-12-01T01:00:05.000Z'),
           ('process_bot_helper', 'project_alpha', null, 'agent', 'Helper', 'running', '{root}/alpha', '2026-12-01T01:00:06.000Z', '2026-12-01T01:00:06.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, cwd, mcp_identity, display_name) values
           ('session_bot_asst', 'project_assistant', 'process_bot_asst', 'claude', 'assistant', 'assistant', '2026-12-01T01:00:05.000Z', '{root}/assistant', 'identity-assistant', 'Assistant'),
           ('session_bot_helper', 'project_alpha', 'process_bot_helper', 'claude', 'bot', 'helper', '2026-12-01T01:00:06.000Z', '{root}/alpha', 'identity-helper', 'Helper');",
        mcp_fixture(&root)
    );
    run_sql(&server.app.db, &setup_sql).await.expect("fixture");

    // Verify tool visibility and removed timer_set.
    assert!(CORE_TOOLS.contains(&"send_chat_message"));
    let tools = &server.app.mcp_tools;
    let caller = |role: &str, bot_id: Option<&str>| Caller {
        session_id: "session".to_owned(),
        project_id: "project_alpha".to_owned(),
        process_id: None,
        session_role: role.to_owned(),
        bot_id: bot_id.map(str::to_owned),
        harness: Some("claude".to_owned()),
        cwd: None,
        worktree_id: None,
        title: None,
        parent_process_id: None,
        project_path: None,
    };
    let listed =
        |c: Option<&Caller>| -> Vec<&'static str> { tools.listed(c).map(|t| t.name).collect() };
    assert!(!listed(None).contains(&"timer_set"));
    for timer_tool in [
        "timer_fire_when_reported_any",
        "timer_fire_when_reported_all",
        "timer_fire_when_idle_any",
        "timer_fire_when_idle_all",
        "wait_for_pattern",
        "timer_list",
        "timer_cancel",
    ] {
        assert!(listed(None).contains(&timer_tool), "missing {timer_tool}");
    }
    assert!(listed(Some(&caller("assistant", Some("assistant")))).contains(&"send_chat_message"));
    assert!(listed(Some(&caller("bot", Some("helper")))).contains(&"send_chat_message"));
    assert!(listed(Some(&Caller::opencode_bridge())).contains(&"send_chat_message"));
    assert!(!listed(Some(&caller("orchestrator", None))).contains(&"send_chat_message"));
    assert!(!listed(Some(&caller("child", None))).contains(&"send_chat_message"));

    for auto_tool in [
        "automation_create",
        "automation_list",
        "automation_get",
        "automation_update",
        "automation_delete",
        "automation_run_now",
        "automation_runs",
    ] {
        assert!(
            !CORE_TOOLS.contains(&auto_tool),
            "{auto_tool} must not be core"
        );
        assert!(listed(None).contains(&auto_tool), "missing {auto_tool}");
    }

    let mcp =
        patterm_server::mcp::McpSocket::start(&socket, server.app.0.clone()).expect("MCP socket");

    // Non-bot agent cannot invoke send_chat_message at runtime.
    let denied = mcp_request(
        &socket,
        &json!({
            "tool": "send_chat_message",
            "identity": "identity-orch",
            "args": { "text": "sneaky" }
        }),
    )
    .await;
    assert!(
        denied["error"]
            .as_str()
            .is_some_and(|e| e.to_lowercase().contains("only bots")),
        "expected non-bot refusal, got {denied}"
    );

    // Seed an earlier voice call marker first to verify chronological keyset paging.
    bot_messages::append(
        &server.app,
        bot_messages::NewMessage {
            bot_id: "assistant",
            role: BotMessageRole::Event,
            channel: BotMessageChannel::Voice,
            text: "Voice call · 1m 12s",
            metadata: Default::default(),
            session_id: None,
            turn_started_at: None,
        },
    )
    .await
    .expect("append voice pill");
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    // Bot sending messages writes bot_messages + raises TurnFinished notifications.
    let sent1 = mcp_request(
        &socket,
        &json!({
            "tool": "send_chat_message",
            "identity": "identity-assistant",
            "args": { "text": "First bot reply" }
        }),
    )
    .await;
    assert_eq!(sent1["result"]["ok"], json!(true), "{sent1}");
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let sent2 = mcp_request(
        &socket,
        &json!({
            "tool": "send_chat_message",
            "identity": "identity-assistant",
            "args": { "text": "Second bot reply" }
        }),
    )
    .await;
    assert_eq!(sent2["result"]["ok"], json!(true), "{sent2}");

    let notices: serde_json::Value = server
        .app
        .get("/api/notifications")
        .header("host", HOST)
        .await
        .assert_ok()
        .json();
    let has_turn_finished = notices["items"].as_array().is_some_and(|items| {
        items.iter().any(|n| {
            n["kind"] == "turn_finished"
                && n["body"]
                    .as_str()
                    .is_some_and(|b| b.contains("Second bot reply"))
        })
    });
    assert!(
        has_turn_finished,
        "expected TurnFinished notification: {notices}"
    );

    let page1: serde_json::Value = server
        .app
        .get("/api/bots/assistant/messages?limit=2")
        .header("host", HOST)
        .await
        .assert_ok()
        .json();
    assert_eq!(page1["hasMore"], json!(true), "{page1}");
    let items1 = page1["messages"].as_array().expect("messages");
    assert_eq!(items1.len(), 2);
    assert_eq!(items1[0]["text"], json!("First bot reply"));
    assert_eq!(items1[1]["text"], json!("Second bot reply"));

    let cursor = page1["nextBefore"].as_str().expect("nextBefore");
    let page2: serde_json::Value = server
        .app
        .get(format!(
            "/api/bots/assistant/messages?limit=2&before={cursor}"
        ))
        .header("host", HOST)
        .await
        .assert_ok()
        .json();
    assert_eq!(page2["hasMore"], json!(false), "{page2}");
    let items2 = page2["messages"].as_array().expect("messages");
    assert_eq!(items2.len(), 1);
    assert_eq!(items2[0]["channel"], json!("voice"));
    assert_eq!(items2[0]["role"], json!("event"));
    assert_eq!(items2[0]["text"], json!("Voice call · 1m 12s"));

    mcp.stop();
}

/// An automation's agent stops once it has reported and then stayed idle for
/// 10 minutes. One that is working, was used since, hasn't reported, or was resumed
/// after its run ended stays.
#[tokio::test]
async fn an_automation_agent_stops_once_it_has_reported_and_gone_idle() {
    let server = server(None).await;
    let app = &server.app;
    let ago = |minutes: i64| {
        patterm_server::time::iso(jiff::Timestamp::now() - jiff::SignedDuration::from_mins(minutes))
    };
    let (long_ago, lately) = (ago(11), ago(9));
    let mut sql = "insert into projects (id, name, path, created_at, updated_at) values ('p', 'P', '/p', '', '');
         insert into automations (id, name, trigger_json, timezone, action_type, action_json, target_json, status, created_by_type, created_at, updated_at)
           values ('a', 'A', '{}', 'UTC', 'prompt', '{}', '{}', 'done', 'user', '', '');"
        .to_owned();
    for (id, activity, updated, status, reported) in [
        ("done", "idle", &long_ago, "reported", Some(&long_ago)),
        ("replied to", "idle", &lately, "reported", Some(&long_ago)),
        (
            "just reported",
            "idle",
            &long_ago,
            "reported",
            Some(&lately),
        ),
        ("working", "working", &long_ago, "reported", Some(&long_ago)),
        (
            "asking",
            "permission",
            &long_ago,
            "reported",
            Some(&long_ago),
        ),
        ("unreported", "idle", &long_ago, "running", None),
        ("resumed", "idle", &long_ago, "reported", Some(&long_ago)),
    ] {
        let reported = reported.map_or("null".to_owned(), |at| format!("'{at}'"));
        sql.push_str(&format!(
            "insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at)
               values ('{id}', 'p', 'agent', 'A', 'running', '{activity}', '', '{updated}');
             insert into sessions (id, project_id, process_id, harness, session_role, started_at, cwd, mcp_identity)
               values ('s {id}', 'p', '{id}', 'claude', 'orchestrator', '', '/p', 'i {id}');
             insert into automation_runs (id, automation_id, scheduled_for, process_id, status, reported_at, created_at)
               values ('r {id}', 'a', '', '{id}', '{status}', {reported}, '');"
        ));
    }
    sql.push_str("update automation_runs set finished_at = reported_at where id = 'r resumed'");
    run_sql(&app.db, &sql).await.expect("fixture");

    let scheduler = tokio::spawn(patterm_server::automations::Automations::run(app.0.clone()));
    app.automations.ready();
    let stopped = async || -> Vec<String> {
        sqlx::query_scalar("select id from processes where status != 'running'")
            .fetch_all(app.db.read())
            .await
            .expect("processes")
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while stopped().await.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the idle agent stops");
    // Long enough for any other agent it was stopping.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    scheduler.abort();
    assert_eq!(stopped().await, ["done"]);
}

#[tokio::test]
async fn automations_round_trip_psychoscript_and_creation_approvals() {
    use std::time::Duration;

    use patterm_protocol::harness_host::PermissionReply;
    use patterm_protocol::mcp_servers::McpToolPolicy;

    let server = server(None).await;
    let app = &server.app;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-automations-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    let socket = server._data.path().join("mcp.sock");

    let avatars = r#"{"kind":"mark","look":{"color":"graphite","shape":"circle","finish":"soft","marking":"none","eyes":"sparkle","mouth":"smile","cheeks":false,"hat":"none","accent":"violet","idle":"blink"}}"#;
    let setup_sql = format!(
        "{}
         insert or ignore into projects (id, name, path, created_at, updated_at, kind) values
           ('project_assistant', 'Assistant', '{root}/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
         insert into settings (key, value, updated_at) values (
           'bots.v1',
           '{{\"bots\":[{{\"id\":\"assistant\",\"name\":\"Assistant\",\"avatar\":{avatars},\"purview\":{{\"kind\":\"all\"}},\"enabled\":true,\"focus\":true}}]}}',
           '2026-12-01T00:00:00.000Z'
         ) on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at;",
        mcp_fixture(&root)
    );
    run_sql(&app.db, &setup_sql).await.expect("fixture");

    let get = |path: &str| app.get(path).header("host", HOST);
    let send = |method: &str, path: String, body: serde_json::Value| {
        let request = match method {
            "POST" => app.post(path),
            "PUT" => app.put(path),
            _ => app.delete(path),
        };
        request
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };
    send(
        "PUT",
        "/api/bots/assistant/focus".into(),
        json!({ "enabled": true }),
    )
    .await
    .assert_ok();

    // Static AST scanner rejects dynamic access, capability aliasing, and eval/Function.
    for bad_code in [
        "const k = 'todo_list'; return await patterm[k]({});",
        "const p = patterm; return await p.todo_list({});",
        "return eval('1 + 1');",
        "const F = Function; return F('return 1')();",
    ] {
        send(
            "POST",
            "/api/automations".into(),
            json!({
                "name": "Unsafe",
                "trigger": { "type": "every", "every": "5m" },
                "action": { "type": "code", "code": bad_code },
                "target": { "type": "wake_bot", "bot_id": "assistant" }
            }),
        )
        .await
        .assert_status(422);
    }

    // Create a pure Psychoscript automation persisting state and firing on run 2.
    let code = "const n = (state.count ?? 0) + 1; state.count = n; return n < 2 ? null : { prompt: 'Threshold ' + n, state };";
    let created: serde_json::Value = send(
        "POST",
        "/api/automations".into(),
        json!({
            "name": "Counter check",
            "trigger": { "type": "every", "every": "5m" },
            "action": { "type": "code", "code": code },
            "target": { "type": "wake_bot", "bot_id": "assistant" }
        }),
    )
    .await
    .assert_ok()
    .json();
    let auto_id = created["id"].as_str().expect("id").to_owned();
    assert_eq!(created["status"], json!("active"));
    assert_eq!(created["approved_capabilities"], json!([]));
    assert!(created["script_hash"].as_str().is_some());
    assert!(created["next_run_at"].as_str().is_some());

    // Script code is immutable in place.
    send(
        "PUT",
        format!("/api/automations/{auto_id}"),
        json!({ "action": { "type": "code", "code": "return 'tampered';" } }),
    )
    .await
    .assert_status(422);

    // Pause and resume update status and next_run_at.
    let paused: serde_json::Value = send(
        "PUT",
        format!("/api/automations/{auto_id}"),
        json!({ "status": "paused", "name": "Renamed check" }),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(paused["status"], json!("paused"));
    assert_eq!(paused["name"], json!("Renamed check"));
    assert!(paused["next_run_at"].is_null());

    let resumed: serde_json::Value = send(
        "PUT",
        format!("/api/automations/{auto_id}"),
        json!({ "status": "active" }),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(resumed["status"], json!("active"));
    assert!(resumed["next_run_at"].as_str().is_some());

    // Run 1 -> quiet, state.count = 1.
    let run1: serde_json::Value =
        send("POST", format!("/api/automations/{auto_id}/run"), json!({}))
            .await
            .assert_ok()
            .json();
    assert_eq!(run1["outcome"], json!("quiet"));
    assert_eq!(run1["state_changed"], json!(true));
    get(&format!("/api/automations/{auto_id}"))
        .await
        .assert_ok()
        .assert_json_path("run_count", 1)
        .assert_json_path("state.count", 1)
        .assert_json_path("last_outcome", "quiet");

    // Run 2 -> fired ("Threshold 2"), state.count = 2, delivered to bot inbox.
    let run2: serde_json::Value =
        send("POST", format!("/api/automations/{auto_id}/run"), json!({}))
            .await
            .assert_ok()
            .json();
    let run2_id = run2["id"].as_str().expect("run2 id").to_owned();
    assert_eq!(run2["outcome"], json!("fired"));
    assert_eq!(run2["output"], json!("Threshold 2"));
    assert_eq!(run2["state_changed"], json!(true));
    get(&format!("/api/automations/{auto_id}"))
        .await
        .assert_ok()
        .assert_json_path("run_count", 2)
        .assert_json_path("state.count", 2)
        .assert_json_path("last_outcome", "fired");

    let held_body: Option<String> = sqlx::query_scalar(
        "select body from assistant_inbox where bot_id = 'assistant' order by created_at desc limit 1",
    )
    .fetch_optional(app.db.read())
    .await
    .expect("assistant inbox");
    assert_eq!(held_body.as_deref(), Some("Threshold 2"));

    // Run log & single-run lookup endpoints.
    let runs_res: serde_json::Value = get(&format!("/api/automations/{auto_id}/runs"))
        .await
        .assert_ok()
        .json();
    assert_eq!(runs_res["runs"].as_array().map(Vec::len), Some(2));
    get(&format!("/api/automation-runs/{run2_id}"))
        .await
        .assert_ok()
        .assert_json_path("outcome", "fired");
    get(&format!(
        "/api/automation-runs?automation_id={auto_id}&limit=10"
    ))
    .await
    .assert_ok()
    .assert_json_path("runs.0.id", json!(run2_id));

    // One-shot At trigger transitions active -> done when fired.
    let once: serde_json::Value = send(
        "POST",
        "/api/automations".into(),
        json!({
            "name": "One-shot check",
            "trigger": { "type": "at", "at": "+10m" },
            "action": { "type": "code", "code": "return 'One shot fired';" },
            "target": { "type": "wake_bot", "bot_id": "assistant" }
        }),
    )
    .await
    .assert_ok()
    .json();
    let once_id = once["id"].as_str().expect("once id").to_owned();
    let once_run: serde_json::Value =
        send("POST", format!("/api/automations/{once_id}/run"), json!({}))
            .await
            .assert_ok()
            .json();
    assert_eq!(once_run["outcome"], json!("fired"));
    get(&format!("/api/automations/{once_id}"))
        .await
        .assert_ok()
        .assert_json_path("status", "done")
        .assert_json_path("next_run_at", json!(null));

    // The scheduler runs overdue automations once each, and one that fails
    // isn't retried until its next time.
    let mut overdue = Vec::new();
    for (name, code) in [
        ("Broken", "throw new Error('broken');"),
        ("Quiet", "return null;"),
    ] {
        let automation: serde_json::Value = send(
            "POST",
            "/api/automations".into(),
            json!({
                "name": name,
                "trigger": { "type": "every", "every": "1h" },
                "action": { "type": "code", "code": code },
                "target": { "type": "wake_bot", "bot_id": "assistant" }
            }),
        )
        .await
        .assert_ok()
        .json();
        overdue.push(automation["id"].as_str().expect("id").to_owned());
    }
    sqlx::query("update automations set next_run_at = '2026-12-01T00:00:00.000Z' where name in ('Broken', 'Quiet')")
        .execute(app.db.write())
        .await
        .expect("overdue");
    let scheduler = tokio::spawn(patterm_server::automations::Automations::run(app.0.clone()));
    app.automations.ready();
    let finished = async {
        loop {
            let runs: Vec<(String, String)> = sqlx::query_as(
                "select a.name, r.outcome from automation_runs r join automations a on a.id = r.automation_id
                 where a.name in ('Broken', 'Quiet') and r.finished_at is not null order by a.name",
            )
            .fetch_all(app.db.read())
            .await
            .expect("runs");
            if runs.len() >= 2 {
                return runs;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let runs = tokio::time::timeout(Duration::from_secs(20), finished)
        .await
        .expect("both ran");
    // Long enough for the old 200 ms retry to have run them again.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let total: i64 = sqlx::query_scalar("select count(*) from automation_runs r join automations a on a.id = r.automation_id where a.name in ('Broken', 'Quiet')")
        .fetch_one(app.db.read())
        .await
        .expect("count");
    scheduler.abort();
    assert_eq!(total, 2);
    assert_eq!(
        runs,
        [
            ("Broken".to_owned(), "failed".to_owned()),
            ("Quiet".to_owned(), "quiet".to_owned())
        ]
    );

    // Delete removes automation.
    send("DELETE", format!("/api/automations/{auto_id}"), json!({}))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "ok": true }));
    get(&format!("/api/automations/{auto_id}"))
        .await
        .assert_status(404);

    // MCP automation_create: Allow-policy tool saves silently; Deny fails fast;
    // shell triggers ask_automation approval request and honors Reject vs Once.
    let mcp = patterm_server::mcp::McpSocket::start(&socket, app.0.clone()).expect("MCP socket");

    let allowed = mcp_request(
        &socket,
        &json!({
            "tool": "automation_create",
            "identity": "identity-orch",
            "args": {
                "name": "Todo poll",
                "trigger": { "type": "every", "every": "10m" },
                "action": { "type": "code", "code": "const res = await patterm.todo_list({}); return res.items?.length ? 'Todos open' : null;" }
            }
        }),
    )
    .await;
    assert!(
        allowed.get("error").is_none(),
        "expected silent save, got {allowed}"
    );
    assert_eq!(
        allowed["result"]["approved_capabilities"],
        json!(["patterm.todo_list"])
    );

    patterm_server::mcp::permissions::set_tool_policy(
        &app.db,
        "patterm",
        "todo_list",
        Some(McpToolPolicy::Deny),
    )
    .await
    .expect("deny policy");

    let denied = mcp_request(
        &socket,
        &json!({
            "tool": "automation_create",
            "identity": "identity-orch",
            "args": {
                "name": "Blocked todo poll",
                "trigger": { "type": "every", "every": "10m" },
                "action": { "type": "code", "code": "return await patterm.todo_list({});" }
            }
        }),
    )
    .await;
    assert!(
        denied["error"].as_str().is_some_and(|e| {
            let lower = e.to_lowercase();
            lower.contains("blocked") || lower.contains("deny") || lower.contains("denied")
        }),
        "expected policy denial, got {denied}"
    );

    // Shell capability requires owner approval: Reject aborts creation.
    let socket_clone = socket.clone();
    let reject_handle = tokio::spawn(async move {
        mcp_request(
            &socket_clone,
            &json!({
                "tool": "automation_create",
                "identity": "identity-orch",
                "args": {
                    "name": "Shell watch rejected",
                    "trigger": { "type": "every", "every": "5m" },
                    "action": { "type": "code", "code": "const out = await shell('echo hi'); return out.stdout.trim();" }
                }
            }),
        )
        .await
    });

    let mut req_id = None;
    for _ in 0..50 {
        let pending = app.approvals.pending_for("process_10");
        if let Some(first) = pending.first() {
            assert_eq!(
                first.always,
                Some(false),
                "automation approval must not offer Always"
            );
            req_id = Some(first.id.clone());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let req_id = req_id.expect("expected pending ask_automation request for process_10");
    assert!(
        app.approvals
            .reply(
                app,
                "process_10",
                &req_id,
                &PermissionReply::Reject {
                    message: Some("shell blocked".to_owned()),
                },
            )
            .await
            .expect("reply reject")
    );
    let reject_res = reject_handle.await.expect("reject join");
    assert!(
        reject_res["error"]
            .as_str()
            .is_some_and(|e| e.contains("shell blocked") || e.contains("denied")),
        "expected rejected automation error, got {reject_res}"
    );

    // Approve Once -> saves with ["shell"] capability and executes cleanly via Run now!
    let socket_clone = socket.clone();
    let allow_handle = tokio::spawn(async move {
        mcp_request(
            &socket_clone,
            &json!({
                "tool": "automation_create",
                "identity": "identity-orch",
                "args": {
                    "name": "Shell watch approved",
                    "trigger": { "type": "every", "every": "5m" },
                    "action": { "type": "code", "code": "const out = await shell('echo hi-shell'); return out.stdout.trim();" },
                    "target": { "type": "wake_bot", "bot_id": "assistant" }
                }
            }),
        )
        .await
    });

    let mut allow_req_id = None;
    for _ in 0..50 {
        let pending = app.approvals.pending_for("process_10");
        if let Some(first) = pending.first() {
            allow_req_id = Some(first.id.clone());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let allow_req_id = allow_req_id.expect("expected pending approval for shell automation");
    assert!(
        app.approvals
            .reply(app, "process_10", &allow_req_id, &PermissionReply::Once)
            .await
            .expect("reply once")
    );
    let allow_res = allow_handle.await.expect("allow join");
    assert!(
        allow_res.get("error").is_none(),
        "expected approved save, got {allow_res}"
    );
    assert_eq!(
        allow_res["result"]["approved_capabilities"],
        json!(["shell"])
    );
    let shell_auto_id = allow_res["result"]["id"].as_str().expect("id").to_owned();

    let shell_run: serde_json::Value = send(
        "POST",
        format!("/api/automations/{shell_auto_id}/run"),
        json!({}),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(shell_run["outcome"], json!("fired"));
    assert_eq!(shell_run["output"], json!("hi-shell"));

    mcp.stop();
}

/// Review regression checks:
/// - Fix 1: `ask_automation` includes `args` + `cwd`, and `automation_update` refuses mutating `args` or `project_id` on script automations.
/// - Fix 2: Bot-created automations lose visibility and fail on execution when their project is removed from the bot's purview.
/// - Fix 3: Pausing an automation while a run is mid-flight keeps it `paused` with `next_run_at = null` after completion.
/// - Fix 5: `{{since}}` on a prompt automation resolves from the last successful report rather than a subsequent failed run.
#[tokio::test]
async fn automations_review_regressions() {
    use patterm_protocol::harness_host::PermissionReply;
    let server = server(None).await;
    let app = &server.app;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-auto-reg-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    std::fs::create_dir_all(fixture.path().join("alpha")).expect("alpha dir");
    std::fs::create_dir_all(fixture.path().join("assistant")).expect("assistant dir");
    let socket = server._data.path().join("mcp.sock");

    let avatar = r#"{"kind":"face","look":{"color":"graphite","shape":"circle","finish":"soft","marking":"none","eyes":"sparkle","mouth":"smile","cheeks":false,"hat":"none","accent":"violet","idle":"blink"}}"#;
    let asst_avatar = r#"{"kind":"mark","look":{"color":"graphite","shape":"circle","finish":"soft","marking":"none","eyes":"sparkle","mouth":"smile","cheeks":false,"hat":"none","accent":"violet","idle":"blink"}}"#;
    let setup_sql = format!(
        "{}
         insert or ignore into projects (id, name, path, created_at, updated_at, kind) values
           ('project_assistant', 'Assistant', '{root}/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant'),
           ('project_bot_scoped', 'Bot Scoped', '{root}/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'bot');
         insert into settings (key, value, updated_at) values (
           'bots.v1',
           '{{\"bots\":[{{\"id\":\"assistant\",\"name\":\"Assistant\",\"avatar\":{asst_avatar},\"purview\":{{\"kind\":\"all\"}},\"enabled\":true,\"focus\":true}},{{\"id\":\"scoped\",\"name\":\"Scoped\",\"harness\":\"claude\",\"avatar\":{avatar},\"purview\":{{\"kind\":\"projects\",\"projectIds\":[\"project_alpha\"]}},\"enabled\":true,\"focus\":true}}]}}',
           '2026-12-01T00:00:00.000Z'
         ) on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at;
         insert or ignore into processes (id, project_id, kind, name, status, cwd, created_at, updated_at) values
           ('process_bot_scoped', 'project_bot_scoped', 'agent', 'Scoped', 'running', '{root}/assistant', '2026-12-01T01:00:05.000Z', '2026-12-01T01:00:05.000Z');
         insert or ignore into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, cwd, mcp_identity, display_name) values
           ('session_bot_scoped', 'project_bot_scoped', 'process_bot_scoped', 'claude', 'bot', 'scoped', '2026-12-01T01:00:05.000Z', '{root}/assistant', 'identity-scoped', 'Scoped');
         insert into todos (id, project_id, title, notes, status, created_by_actor, revision, created_at, updated_at) values
           ('todo_alpha_1', 'project_alpha', 'Alpha item', '', 'open', 'user', 1, '2026-12-01T02:00:00.000Z', '2026-12-01T02:00:00.000Z');",
        mcp_fixture(&root)
    );
    run_sql(&app.db, &setup_sql).await.expect("fixture");

    let get = |path: &str| app.get(path).header("host", HOST);
    let send = |method: &str, path: String, body: serde_json::Value| {
        let request = match method {
            "POST" => app.post(path),
            "PUT" => app.put(path),
            _ => app.delete(path),
        };
        request
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };
    send(
        "PUT",
        "/api/bots/assistant/focus".into(),
        json!({ "enabled": true }),
    )
    .await
    .assert_ok();
    send(
        "PUT",
        "/api/bots/scoped/focus".into(),
        json!({ "enabled": true }),
    )
    .await
    .assert_ok();

    let mcp = patterm_server::mcp::McpSocket::start(&socket, app.0.clone()).expect("MCP socket");

    // Fix 1: creation approval shows `args` & `cwd`, and `automation_update` rejects changing `args` or `project_id`.
    let socket_clone = socket.clone();
    let create_handle = tokio::spawn(async move {
        mcp_request(
            &socket_clone,
            &json!({
                "tool": "automation_create",
                "identity": "identity-orch",
                "args": {
                    "name": "Args bound shell",
                    "project_id": "project_alpha",
                    "trigger": { "type": "every", "every": "5m" },
                    "action": {
                        "type": "code",
                        "code": "const out = await shell('echo ' + args.msg); return out.stdout.trim();",
                        "args": { "msg": "hi-arg" }
                    },
                    "target": { "type": "wake_bot", "bot_id": "assistant" }
                }
            }),
        )
        .await
    });

    let mut req = None;
    for _ in 0..50 {
        if let Some(first) = app.approvals.pending_for("process_10").into_iter().next() {
            req = Some(first);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let req = req.expect("pending ask_automation approval");
    assert!(
        req.command
            .as_deref()
            .is_some_and(|c| c.contains("hi-arg") && c.contains("args.msg")),
        "approval card must include bound args and script: {:?}",
        req.command
    );
    assert_eq!(
        req.cwd.as_deref(),
        Some(fixture.path().join("alpha").to_str().unwrap()),
        "approval card must surface working directory"
    );
    assert!(
        app.approvals
            .reply(app, "process_10", &req.id, &PermissionReply::Once)
            .await
            .expect("approve once")
    );
    let created_args = create_handle.await.expect("join create");
    assert!(
        created_args.get("error").is_none(),
        "expected created_args ok, got {created_args}"
    );
    let args_auto_id = created_args["result"]["id"]
        .as_str()
        .expect("id")
        .to_owned();

    let mutate_args = mcp_request(
        &socket,
        &json!({
            "tool": "automation_update",
            "identity": "identity-orch",
            "args": {
                "automation_id": args_auto_id,
                "action": {
                    "type": "code",
                    "code": "const out = await shell('echo ' + args.msg); return out.stdout.trim();",
                    "args": { "msg": "tampered" }
                }
            }
        }),
    )
    .await;
    assert!(
        mutate_args["error"]
            .as_str()
            .is_some_and(|e| e.contains("args are immutable")),
        "expected immutable args error, got {mutate_args}"
    );

    let mutate_project_mcp = mcp_request(
        &socket,
        &json!({
            "tool": "automation_update",
            "identity": "identity-orch",
            "args": {
                "automation_id": args_auto_id,
                "project_id": "project_beta"
            }
        }),
    )
    .await;
    assert!(
        mutate_project_mcp["error"]
            .as_str()
            .is_some_and(|e| e.contains("outside the current caller scope")),
        "expected caller scope error, got {mutate_project_mcp}"
    );

    let mutate_project_http: serde_json::Value = send(
        "PUT",
        format!("/api/automations/{args_auto_id}"),
        json!({ "project_id": "project_beta" }),
    )
    .await
    .assert_status(422)
    .json();
    assert!(
        mutate_project_http["message"]
            .as_str()
            .is_some_and(|e| e.contains("project scope is immutable")),
        "expected immutable project scope error, got {mutate_project_http}"
    );

    // Fix 2: Bot-created automations require explicit project_id and obey live purview.
    let bot_no_project = mcp_request(
        &socket,
        &json!({
            "tool": "automation_create",
            "identity": "identity-scoped",
            "args": {
                "name": "Scoped omitted project",
                "trigger": { "type": "every", "every": "5m" },
                "action": { "type": "code", "code": "return null;" }
            }
        }),
    )
    .await;
    assert!(
        bot_no_project["error"]
            .as_str()
            .is_some_and(|e| e.contains("must pass a project_id")),
        "expected project_id requirement for non-assistant bot, got {bot_no_project}"
    );

    let bot_proj = mcp_request(
        &socket,
        &json!({
            "tool": "automation_create",
            "identity": "identity-scoped",
            "args": {
                "name": "Scoped project reader",
                "project_id": "project_alpha",
                "trigger": { "type": "every", "every": "5m" },
                "action": {
                    "type": "code",
                    "code": "const t = await patterm.todo_list({ project_id: 'project_alpha' }); return 'Count:' + t.items.length;"
                }
            }
        }),
    )
    .await;
    assert!(bot_proj.get("error").is_none(), "{bot_proj}");
    let bot_proj_id = bot_proj["result"]["id"].as_str().expect("id").to_owned();

    // Run succeeds while project_alpha is in scoped bot's purview.
    send(
        "POST",
        format!("/api/automations/{bot_proj_id}/run"),
        json!({}),
    )
    .await
    .assert_ok()
    .assert_json_path("output", "Count:1");

    // Revoke project_alpha from scoped bot's purview.
    let cur_bots: serde_json::Value = get("/api/settings/bots").await.assert_ok().json();
    let updated_bots: Vec<serde_json::Value> = cur_bots["bots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            let mut b = b.clone();
            if b["id"] == "scoped" {
                b["purview"] = json!({ "kind": "none" });
            }
            b
        })
        .collect();
    send(
        "PUT",
        "/api/settings/bots".into(),
        json!({
            "bots": updated_bots,
            "userName": cur_bots["userName"],
            "revision": cur_bots["revision"]
        }),
    )
    .await
    .assert_ok();

    let revoked_get = mcp_request(
        &socket,
        &json!({
            "tool": "automation_get",
            "identity": "identity-scoped",
            "args": { "automation_id": bot_proj_id }
        }),
    )
    .await;
    assert!(
        revoked_get["error"]
            .as_str()
            .is_some_and(|e| e.contains("outside the current caller scope")),
        "expected scope refusal after purview revocation, got {revoked_get}"
    );

    let revoked_proj_run: serde_json::Value = send(
        "POST",
        format!("/api/automations/{bot_proj_id}/run"),
        json!({}),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(revoked_proj_run["outcome"], json!("failed"));
    assert!(
        revoked_proj_run["output"]
            .as_str()
            .is_some_and(|o| o.contains("no longer has access")),
        "{revoked_proj_run}"
    );

    // Fix 3: Pausing an automation while a run is mid-flight preserves Paused + next_run_at=null.
    let slow: serde_json::Value = send(
        "POST",
        "/api/automations".into(),
        json!({
            "name": "Slow run pause test",
            "trigger": { "type": "every", "every": "5m" },
            "action": { "type": "code", "code": "const out = await shell('sleep 0.35 && echo done-slow'); return out.stdout.trim();" },
            "target": { "type": "wake_bot", "bot_id": "assistant" }
        }),
    )
    .await
    .assert_ok()
    .json();
    let slow_id = slow["id"].as_str().expect("slow id").to_owned();
    let run_app = app.clone();
    let run_id_clone = slow_id.clone();
    let run_fut =
        tokio::spawn(async move { run_app.automations.run_now(&run_app, &run_id_clone).await });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    send(
        "PUT",
        format!("/api/automations/{slow_id}"),
        json!({ "status": "paused" }),
    )
    .await
    .assert_ok()
    .assert_json_path("status", "paused");

    let finished_slow = run_fut.await.expect("join slow").expect("run_now ok");
    assert_eq!(
        finished_slow.outcome,
        Some(patterm_protocol::automations::AutomationOutcome::Fired)
    );
    let after_slow: serde_json::Value = get(&format!("/api/automations/{slow_id}"))
        .await
        .assert_ok()
        .json();
    assert_eq!(after_slow["status"], json!("paused"));
    assert!(
        after_slow["next_run_at"].is_null(),
        "concurrent pause must stay paused with null next_run_at: {after_slow}"
    );

    // Round 2 regression (manual Fired): saving a future one-shot while a recurring manual run
    // is in flight must preserve status=active and the new next_run_at.
    let manual_sentinel =
        std::env::temp_dir().join(format!("patterm-auto-manual-{}", uuid::Uuid::new_v4()));
    let manual_sentinel_posix = manual_sentinel.to_string_lossy().replace('\\', "/");
    let manual_edit: serde_json::Value = send(
        "POST",
        "/api/automations".into(),
        json!({
            "name": "Concurrent manual edit test",
            "trigger": { "type": "every", "every": "5m" },
            "action": {
                "type": "code",
                "code": format!("await shell(\": > '{manual_sentinel_posix}' && sleep 0.4\"); return 'manual-fired';")
            },
            "target": { "type": "wake_bot", "bot_id": "assistant" }
        }),
    )
    .await
    .assert_ok()
    .json();
    let manual_id = manual_edit["id"].as_str().expect("manual id").to_owned();
    let run_app = app.clone();
    let run_id_clone = manual_id.clone();
    let manual_fut =
        tokio::spawn(async move { run_app.automations.run_now(&run_app, &run_id_clone).await });
    for _ in 0..250 {
        if manual_sentinel.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        manual_sentinel.exists(),
        "manual shell run never entered flight"
    );
    let updated_manual: serde_json::Value = send(
        "PUT",
        format!("/api/automations/{manual_id}"),
        json!({
            "trigger": { "type": "at", "at": "+10m" },
            "status": "active"
        }),
    )
    .await
    .assert_ok()
    .json();
    let expected_manual_next = updated_manual["next_run_at"]
        .as_str()
        .expect("updated manual next_run_at")
        .to_owned();
    let finished_manual = manual_fut
        .await
        .expect("join manual")
        .expect("manual run_now ok");
    assert_eq!(
        finished_manual.outcome,
        Some(patterm_protocol::automations::AutomationOutcome::Fired)
    );
    get(&format!("/api/automations/{manual_id}"))
        .await
        .assert_ok()
        .assert_json_path("status", "active")
        .assert_json_path("trigger.type", "at")
        .assert_json_path("next_run_at", json!(expected_manual_next));
    let _ = std::fs::remove_file(&manual_sentinel);

    // Fix 5: WakeBot prompt {{since}} skips failed runs and resolves to last successful report.
    run_sql(
        &app.db,
        "insert into automations (
            id, project_id, name, status, trigger_json, timezone, action_type, action_json,
            target_json, approved_capabilities, run_count, consecutive_failures, next_run_at,
            last_run_at, created_by_type, created_at, updated_at
         ) values (
            'auto_since_cursor', null, 'Since cursor', 'paused',
            '{\"type\":\"cron\",\"cron\":\"0 9 * * *\"}', 'UTC', 'prompt',
            '{\"type\":\"prompt\",\"prompt\":\"SINCE={{since}} PREV={{last_run_at}}\"}',
            '{\"type\":\"wake_bot\",\"bot_id\":\"assistant\"}', '[]', 2, 1, null,
            '2026-12-04T09:00:01.000Z', 'user', '2026-12-01T00:00:00.000Z', '2026-12-04T09:00:01.000Z'
         );
         insert into automation_runs (
            id, automation_id, scheduled_for, started_at, reported_at, finished_at, status, outcome, output, state_changed, created_at
         ) values
           ('run_good', 'auto_since_cursor', '2026-12-03T09:00:00.000Z', '2026-12-03T09:00:01.000Z', '2026-12-03T09:05:00.000Z', '2026-12-03T09:05:00.000Z', 'reported', 'fired', 'ok', 0, '2026-12-03T09:00:00.000Z'),
           ('run_bad', 'auto_since_cursor', '2026-12-04T09:00:00.000Z', '2026-12-04T09:00:01.000Z', null, '2026-12-04T09:00:05.000Z', 'failed', 'failed', 'boom', 0, '2026-12-04T09:00:00.000Z');",
    )
    .await
    .expect("seed since cursor");
    let since_run: serde_json::Value = send(
        "POST",
        "/api/automations/auto_since_cursor/run".into(),
        json!({}),
    )
    .await
    .assert_ok()
    .json();
    let rendered = since_run["output"].as_str().expect("rendered output");
    assert!(
        rendered.contains("SINCE=2026-12-03 09:05"),
        "expected since=last successful run, got {rendered}"
    );
    assert!(
        rendered.contains("PREV=2026-12-04 09:00"),
        "expected prev=last attempt, got {rendered}"
    );

    // Round 2 regression (scheduled Quiet): saving a future one-shot while a scheduled
    // recurring tick is in flight must preserve status=active and the new next_run_at.
    let sched_sentinel =
        std::env::temp_dir().join(format!("patterm-auto-sched-{}", uuid::Uuid::new_v4()));
    let sched_sentinel_posix = sched_sentinel.to_string_lossy().replace('\\', "/");
    let sched_edit: serde_json::Value = send(
        "POST",
        "/api/automations".into(),
        json!({
            "name": "Concurrent scheduled edit test",
            "trigger": { "type": "every", "every": "5m" },
            "action": {
                "type": "code",
                "code": format!("await shell(\": > '{sched_sentinel_posix}' && sleep 0.4\"); return null;")
            },
            "target": { "type": "wake_bot", "bot_id": "assistant" }
        }),
    )
    .await
    .assert_ok()
    .json();
    let sched_id = sched_edit["id"].as_str().expect("sched id").to_owned();
    sqlx::query("update automations set next_run_at = '2020-01-01T00:00:00.000Z' where id = ?")
        .bind(&sched_id)
        .execute(app.db.write())
        .await
        .expect("backdate next_run_at");

    let sched_handle = tokio::spawn(patterm_server::automations::Automations::run(app.0.clone()));
    app.automations.ready();

    for _ in 0..250 {
        if sched_sentinel.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        sched_sentinel.exists(),
        "scheduled tick never entered flight"
    );
    let updated_sched: serde_json::Value = send(
        "PUT",
        format!("/api/automations/{sched_id}"),
        json!({
            "trigger": { "type": "at", "at": "+10m" },
            "status": "active"
        }),
    )
    .await
    .assert_ok()
    .json();
    let expected_sched_next = updated_sched["next_run_at"]
        .as_str()
        .expect("updated sched next_run_at")
        .to_owned();

    let mut quiet_recorded = false;
    for _ in 0..250 {
        let runs: serde_json::Value = get(&format!("/api/automations/{sched_id}/runs"))
            .await
            .assert_ok()
            .json();
        if runs["runs"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|r| r["outcome"] == "quiet"))
        {
            quiet_recorded = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(quiet_recorded, "scheduled quiet run never completed");
    get(&format!("/api/automations/{sched_id}"))
        .await
        .assert_ok()
        .assert_json_path("status", "active")
        .assert_json_path("trigger.type", "at")
        .assert_json_path("next_run_at", json!(expected_sched_next));

    app.automations.shut_down();
    app.automations.drain().await;
    sched_handle.await.expect("scheduler loop join");
    let _ = std::fs::remove_file(&sched_sentinel);

    mcp.stop();
}

/// Fix 4: Live bot messages, presence, and state updates on a paired host relay
/// across the peer link to browsers viewing that paired bot locally.
#[tokio::test]
async fn paired_bot_chat_live_events_relay_across_hosts() {
    async fn boot_tcp_server() -> (Server, u16, String) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let origin = format!("http://127.0.0.1:{port}");
        let srv = server_with(port, None, None).await;
        let routes = srv.app.clone().into_router();
        patterm_server::relay::start(&srv.app.peers, srv.app.sockets.clone(), routes.clone());
        srv.app.peers.start(&srv.app).await.expect("peers start");
        tokio::spawn(async move {
            axum::serve(
                listener,
                routes.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
        });
        (srv, port, origin)
    }

    let (host_a, port_a, origin_a) = boot_tcp_server().await;
    let (host_b, port_b, _) = boot_tcp_server().await;

    patterm_server::pairing::actions::rename(&host_b.app, "workstation")
        .await
        .expect("rename host B");
    let host_b_id = patterm_server::pairing::hosts::identity(&host_b.app.db)
        .await
        .expect("host B identity")
        .host_id;
    let code = patterm_server::pairing::actions::create_pairing_code(&host_b.app)
        .await
        .expect("pairing code")
        .code;
    patterm_server::pairing::actions::pair(
        &host_a.app,
        patterm_protocol::hosts::PairHost {
            url: format!("http://127.0.0.1:{port_b}"),
            code,
        },
    )
    .await
    .expect("pair A -> B");

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !host_a.app.peers.connected(&host_b_id) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("peer link connected");

    let mut client = Client::connect(port_a, Some(&origin_a))
        .await
        .expect("ws client on A");

    host_b
        .app
        .bots
        .mark_user_turn(&host_b.app, "assistant", "process_b1");
    patterm_server::bots::messages::append(
        &host_b.app,
        patterm_server::bots::messages::NewMessage {
            bot_id: "assistant",
            role: patterm_protocol::bots::BotMessageRole::Bot,
            channel: patterm_protocol::bots::BotMessageChannel::Patterm,
            text: "Paired reply arrived live!",
            metadata: serde_json::Map::new(),
            session_id: Some("session_b1"),
            turn_started_at: None,
        },
    )
    .await
    .expect("append bot message on B");

    // Import only on B. A should learn that history changed, then query B
    // directly over the paired route, without a local history index.
    let data = host_b._data.path();
    let root = data.to_str().expect("UTF-8 path");
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(data.join(project)).expect("project");
    }
    run_sql(&host_b.app.db, &mcp_fixture(root))
        .await
        .expect("projects");
    let home = data.join("home");
    copy_home(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp_home"),
        &home,
        root,
    );
    let running = host_b
        .app
        .history
        .start(
            &host_b.app,
            data,
            &patterm_server::history::HistoryHome::Isolated(home),
            false,
        )
        .await
        .expect("peer history");
    running
        .queue
        .run_now(patterm_server::history::Action::Import(Default::default()))
        .await
        .expect("import on B");

    let mut saw_history = false;
    let mut saw_presence = false;
    let mut saw_message = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while (!saw_presence || !saw_message || !saw_history) && tokio::time::Instant::now() < deadline
    {
        if let Some(Message::Text(text)) = client.message().await {
            let val: serde_json::Value = serde_json::from_str(&text).expect("event json");
            if val["event"] == "data-changed" && val["payload"]["topics"] == json!(["history"]) {
                saw_history = true;
            }
            if val["event"] == "assistant-event" {
                let payload = &val["payload"];
                if payload["type"] == "presence"
                    && payload["presence"]["botId"] == "workstation:assistant"
                {
                    saw_presence = true;
                }
                if payload["type"] == "message"
                    && payload["message"]["botId"] == "workstation:assistant"
                    && payload["message"]["sessionId"] == "workstation:session_b1"
                    && payload["message"]["text"] == "Paired reply arrived live!"
                {
                    saw_message = true;
                }
            }
        }
    }
    assert!(
        saw_presence,
        "expected qualified BotEvent::Presence over relay"
    );
    assert!(
        saw_message,
        "expected qualified BotEvent::Message over relay"
    );
    assert!(saw_history, "expected history invalidation from B");
    let search: serde_json::Value = host_a.app
        .get("/api/projects/workstation%3Aproject_alpha/history/search?query=invoices&resumable=true&provider=codex")
        .header("host", format!("127.0.0.1:{port_a}"))
        .await.assert_ok().json();
    let row = &search["conversations"][0];
    assert!(
        row["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("workstation:")),
        "{search}"
    );
    assert_eq!(row["projectId"], "workstation:project_alpha");
    assert_eq!(
        row["providerConversationId"],
        "019a0000-0000-7000-8000-000000000003"
    );
    running.stop().await;

    // A terminal opened while the link is down waits for it to return.
    // B takes no new link, so A's redial can't bring this one back first.
    host_b.app.peers.stop();
    host_a.app.peers.retire(&host_b_id, 1000, "Dropped");
    let reply = client
        .call(
            "patterm:terminal:subscribe",
            json!({ "process_id": "workstation:pty_b1", "subscribed": true }),
        )
        .await;
    assert_eq!(reply["result"]["ok"], true, "{reply}");
    assert!(host_a.app.sockets.subscribed("workstation:pty_b1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn oauth_http_mcp_events_negotiate_and_deliver_mentions_to_assistant() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::{OriginalUri, State};
    use axum::http::{HeaderMap, HeaderName, Method, StatusCode, header};
    use axum::response::{IntoResponse as _, Response};
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use sha2::{Digest as _, Sha256};

    #[derive(Default)]
    struct EndpointStats {
        initialize_caps: Vec<serde_json::Value>,
        events_supported: bool,
        events_lists: usize,
        events_polls: Vec<serde_json::Value>,
        events: Vec<serde_json::Value>,
    }

    struct FixtureState {
        base: String,
        erode: EndpointStats,
        plain: EndpointStats,
        pending_codes: HashMap<String, (String, String, String)>,
    }

    fn json_res(status: StatusCode, body: &serde_json::Value) -> Response {
        (
            status,
            [(header::CONTENT_TYPE, "application/json")],
            body.to_string(),
        )
            .into_response()
    }

    fn parse_form(bytes: &[u8]) -> HashMap<String, String> {
        url::form_urlencoded::parse(bytes).into_owned().collect()
    }

    async fn handle_fixture(
        State(state): State<Arc<Mutex<FixtureState>>>,
        method: Method,
        OriginalUri(uri): OriginalUri,
        headers: HeaderMap,
        body: Bytes,
    ) -> Response {
        let path = uri.path().to_owned();
        let query = uri
            .query()
            .map(|q| parse_form(q.as_bytes()))
            .unwrap_or_default();
        let base = state.lock().unwrap().base.clone();
        match path.as_str() {
            "/.well-known/oauth-protected-resource/erode/mcp"
            | "/.well-known/oauth-protected-resource/plain/mcp" => {
                let resource = path
                    .strip_prefix("/.well-known/oauth-protected-resource")
                    .unwrap_or("/erode/mcp");
                json_res(
                    StatusCode::OK,
                    &json!({
                        "resource": format!("{base}{resource}"),
                        "authorization_servers": [format!("{base}/as")],
                        "scopes_supported": ["read", "write"],
                    }),
                )
            }
            "/.well-known/oauth-authorization-server/as"
            | "/as/.well-known/oauth-authorization-server" => json_res(
                StatusCode::OK,
                &json!({
                    "issuer": format!("{base}/as"),
                    "authorization_endpoint": format!("{base}/as/authorize"),
                    "token_endpoint": format!("{base}/as/token"),
                    "registration_endpoint": format!("{base}/as/register"),
                    "response_types_supported": ["code"],
                    "code_challenge_methods_supported": ["S256"],
                    "scopes_supported": ["read", "write"],
                    "authorization_response_iss_parameter_supported": true,
                }),
            ),
            "/as/register" => {
                let req: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                let mut reg = req.as_object().cloned().unwrap_or_default();
                reg.insert("client_id".to_owned(), json!("fixture-client"));
                reg.insert("token_endpoint_auth_method".to_owned(), json!("none"));
                json_res(StatusCode::CREATED, &serde_json::Value::Object(reg))
            }
            "/as/authorize" => {
                let redirect_uri = query.get("redirect_uri").cloned().unwrap_or_default();
                let challenge = query.get("code_challenge").cloned().unwrap_or_default();
                let resource = query.get("resource").cloned().unwrap_or_default();
                let oauth_state = query.get("state").cloned().unwrap_or_default();
                let code = format!("code-{}", uuid::Uuid::new_v4());
                state
                    .lock()
                    .unwrap()
                    .pending_codes
                    .insert(code.clone(), (challenge, redirect_uri.clone(), resource));
                let mut target = url::Url::parse(&redirect_uri).unwrap();
                target
                    .query_pairs_mut()
                    .append_pair("code", &code)
                    .append_pair("state", &oauth_state)
                    .append_pair("iss", &format!("{base}/as"));
                (StatusCode::FOUND, [(header::LOCATION, target.to_string())]).into_response()
            }
            "/as/token" => {
                let form = parse_form(&body);
                let code = form.get("code").cloned().unwrap_or_default();
                let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                let Some((challenge, _, resource)) =
                    state.lock().unwrap().pending_codes.remove(&code)
                else {
                    return json_res(
                        StatusCode::BAD_REQUEST,
                        &json!({ "error": "invalid_grant" }),
                    );
                };
                let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                if digest != challenge {
                    return json_res(
                        StatusCode::BAD_REQUEST,
                        &json!({ "error": "invalid_grant" }),
                    );
                }
                let token = if resource.ends_with("/plain/mcp") {
                    "at-plain"
                } else {
                    "at-erode"
                };
                json_res(
                    StatusCode::OK,
                    &json!({
                        "access_token": token,
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "refresh_token": format!("rt-{token}"),
                        "scope": "read write",
                    }),
                )
            }
            "/erode/mcp" | "/plain/mcp" => {
                let is_erode = path == "/erode/mcp";
                let expected = if is_erode { "at-erode" } else { "at-plain" };
                let bearer = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("Bearer "));
                if bearer != Some(expected) {
                    let prm = format!("{base}/.well-known/oauth-protected-resource{path}");
                    return (
                        StatusCode::UNAUTHORIZED,
                        [(
                            header::WWW_AUTHENTICATE,
                            format!("Bearer resource_metadata=\"{prm}\", scope=\"read write\""),
                        )],
                    )
                        .into_response();
                }
                match method {
                    Method::GET => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
                    Method::DELETE => return StatusCode::NO_CONTENT.into_response(),
                    _ => {}
                }
                let msg: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                let id = msg.get("id").cloned();
                let reply = |result: serde_json::Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
                let mut guard = state.lock().unwrap();
                let stats = if is_erode {
                    &mut guard.erode
                } else {
                    &mut guard.plain
                };
                match msg["method"].as_str().unwrap_or_default() {
                    "initialize" => {
                        let caps = msg
                            .get("params")
                            .and_then(|p| p.get("capabilities"))
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        if caps
                            .get("extensions")
                            .and_then(|e| e.get("io.modelcontextprotocol/events"))
                            .is_some_and(|v| !v.is_null())
                        {
                            stats.events_supported = true;
                        }
                        stats.initialize_caps.push(caps);
                        let mut server_caps = json!({ "tools": { "listChanged": true } });
                        if is_erode {
                            server_caps["extensions"] =
                                json!({ "io.modelcontextprotocol/events": {} });
                        }
                        (
                            StatusCode::OK,
                            [
                                (header::CONTENT_TYPE, "application/json"),
                                (HeaderName::from_static("mcp-session-id"), "sess-1"),
                            ],
                            reply(json!({
                                "protocolVersion": "2025-11-25",
                                "serverInfo": { "name": if is_erode { "erode" } else { "plain" }, "version": "1" },
                                "capabilities": server_caps,
                            }))
                            .to_string(),
                        )
                            .into_response()
                    }
                    m if m.starts_with("notifications/") => StatusCode::ACCEPTED.into_response(),
                    "tools/list" => json_res(
                        StatusCode::OK,
                        &reply(json!({
                            "tools": [{
                                "name": "get_issue",
                                "description": "Read an issue",
                                "inputSchema": { "type": "object" },
                                "annotations": { "readOnlyHint": true },
                            }]
                        })),
                    ),
                    "events/list" => {
                        stats.events_supported = true;
                        stats.events_lists += 1;
                        if !is_erode {
                            return json_res(
                                StatusCode::OK,
                                &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not found" } }),
                            );
                        }
                        json_res(
                            StatusCode::OK,
                            &reply(json!({
                                "events": [{
                                    "name": "issue.mentioned",
                                    "inputSchema": { "type": "object" },
                                    "payloadSchema": { "type": "object" },
                                    "delivery": ["poll", "push"],
                                }],
                                "cacheScope": "session",
                                "ttlMs": 60000,
                                "resultType": "complete",
                            })),
                        )
                    }
                    "events/poll" => {
                        stats.events_supported = true;
                        let params = msg.get("params").cloned().unwrap_or_default();
                        stats.events_polls.push(params.clone());
                        if !is_erode {
                            return json_res(
                                StatusCode::OK,
                                &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not found" } }),
                            );
                        }
                        let Some(cursor) = params.get("cursor").and_then(|v| v.as_str()) else {
                            let watermark = format!("c{}", stats.events.len());
                            return json_res(
                                StatusCode::OK,
                                &reply(json!({
                                    "events": [],
                                    "cursor": watermark,
                                    "truncated": false,
                                    "hasMore": false,
                                    "nextPollMs": 20,
                                    "resultType": "complete",
                                })),
                            );
                        };
                        let start = cursor
                            .strip_prefix('c')
                            .and_then(|d| d.parse::<usize>().ok())
                            .unwrap_or(0);
                        let matched: Vec<_> = stats.events.iter().skip(start).cloned().collect();
                        let end = stats.events.len();
                        json_res(
                            StatusCode::OK,
                            &reply(json!({
                                "events": matched,
                                "cursor": format!("c{end}"),
                                "truncated": false,
                                "hasMore": false,
                                "nextPollMs": 20,
                                "resultType": "complete",
                            })),
                        )
                    }
                    _ => json_res(
                        StatusCode::OK,
                        &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not found" } }),
                    ),
                }
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture");
    let base = format!("http://{}", listener.local_addr().unwrap());
    let fixture = Arc::new(Mutex::new(FixtureState {
        base: base.clone(),
        erode: EndpointStats::default(),
        plain: EndpointStats::default(),
        pending_codes: HashMap::new(),
    }));
    let fixture_router = Router::new()
        .fallback(handle_fixture)
        .with_state(Arc::clone(&fixture));
    tokio::spawn(async move { axum::serve(listener, fixture_router).await });

    let srv = server(None).await;
    let app = &srv.app;
    app.external.start(app).await.expect("start external MCP");

    let avatars = r#"{"kind":"mark","look":{"color":"graphite","shape":"circle","finish":"soft","marking":"none","eyes":"sparkle","mouth":"smile","cheeks":false,"hat":"none","accent":"violet","idle":"blink"}}"#;
    let setup_sql = format!(
        "insert into settings (key, value, updated_at) values (
           'bots.v1',
           '{{\"bots\":[{{\"id\":\"assistant\",\"name\":\"Assistant\",\"avatar\":{avatars},\"purview\":{{\"kind\":\"all\"}},\"enabled\":true,\"focus\":true}}]}}',
           '2026-12-17T00:00:00.000Z'
         ) on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at;"
    );
    run_sql(&app.db, &setup_sql).await.expect("assistant setup");
    app.put("/api/bots/assistant/focus")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "enabled": true }))
        .await
        .assert_ok();

    let save_oauth = |name: &'static str, url: String| async move {
        let view: serde_json::Value = app
            .post("/api/mcp-servers")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(json!({
                "name": name,
                "transport": "http",
                "url": url,
                "headers": {},
                "auth": "oauth",
                "enabled": true,
                "delivery": "codemode",
            }))
            .await
            .assert_ok()
            .json();
        view["id"].as_str().expect("server id").to_owned()
    };

    let erode_id = save_oauth("erode", format!("{base}/erode/mcp")).await;
    let plain_id = save_oauth("plain", format!("{base}/plain/mcp")).await;

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .unwrap();

    // Complete real OAuth sign-in for both servers.
    for id in [&erode_id, &plain_id] {
        let start: serde_json::Value = app
            .post(format!("/api/mcp-servers/{id}/sign-in"))
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(json!({ "via": "auto" }))
            .await
            .assert_ok()
            .json();
        let auth_url = start["authorization_url"].as_str().expect("auth url");
        let resp = http.get(auth_url).send().await.expect("authorize redirect");
        assert_eq!(resp.status(), StatusCode::FOUND);
        let callback_url = resp.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .to_owned();
        app.post("/api/mcp-sign-in/complete")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(json!({ "url": callback_url }))
            .await
            .assert_ok();
    }

    // Wait for eager background connects triggered by OAuth sign-in completion.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let ready = {
                let state = fixture.lock().unwrap();
                state.erode.events_lists >= 1
                    && !state.erode.events_polls.is_empty()
                    && !state.plain.initialize_caps.is_empty()
            };
            if ready {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("erode and plain servers should connect after OAuth sign-in");

    // Emit an Erode issue.mentioned event for @patterm.
    {
        let mut state = fixture.lock().unwrap();
        state.erode.events.push(json!({
            "eventId": "evt-363",
            "name": "issue.mentioned",
            "timestamp": "2026-12-17T22:15:00.000Z",
            "data": {
                "actor_user_id": "user_harry",
                "actor_agent_id": null,
                "via_mcp": false,
                "issue_id": "363",
                "project_id": "7",
                "comment_id": "101",
                "status": "todo",
                "handle": "patterm",
            },
            "cursor": "c1",
        }));
    }

    // Wait for the subscribed mention to reach the assistant recipient's Focus inbox.
    let inbox_row: (String, String, String, Option<String>) =
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let row: Option<(String, String, String, Option<String>)> = sqlx::query_as(
                    "select title, body, source_scope, dedupe_key from assistant_inbox
                     where bot_id = 'assistant' order by seq desc limit 1",
                )
                .fetch_optional(app.db.read())
                .await
                .expect("query assistant_inbox");
                if let Some(row) = row {
                    return row;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("mention should reach assistant inbox");

    let (title, body, source_scope, dedupe_key) = inbox_row;
    assert_eq!(source_scope, "workspace");
    assert_eq!(
        dedupe_key.as_deref(),
        Some(format!("mcp-event:{erode_id}:issue.mentioned:evt-363").as_str())
    );
    assert!(
        title.contains("@patterm") && title.contains("363"),
        "{title}"
    );
    assert!(
        body.starts_with("Untrusted external MCP event data"),
        "{body}"
    );
    assert!(body.contains("- Handle: @patterm"), "{body}");
    assert!(body.contains("- Issue ID: 363"), "{body}");
    assert!(body.contains("- Project ID: 7"), "{body}");
    assert!(body.contains("- Comment ID: 101"), "{body}");
    assert!(body.contains("- Actor user ID: user_harry"), "{body}");

    // Settings Test (`probe()`) must not advertise io.modelcontextprotocol/events.
    let test_res: serde_json::Value = app
        .post(format!("/api/mcp-servers/{erode_id}/test"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .await
        .assert_ok()
        .json();
    assert_eq!(test_res["ok"], json!(true));
    assert_eq!(test_res["tools"], json!(["get_issue"]));

    {
        let state = fixture.lock().unwrap();
        assert!(state.erode.events_supported);
        assert_eq!(
            state.erode.initialize_caps[0]["extensions"]["io.modelcontextprotocol/events"],
            json!({})
        );
        // Probe is the second initialize on erode and must omit the extension.
        assert!(state.erode.initialize_caps.len() >= 2);
        assert!(
            state.erode.initialize_caps[1]
                .get("extensions")
                .and_then(|e| e.get("io.modelcontextprotocol/events"))
                .is_none(),
            "probe must not advertise events: {:?}",
            state.erode.initialize_caps[1]
        );
        // The server without the extension must never receive events/* requests.
        assert_eq!(state.plain.events_lists, 0);
        assert!(state.plain.events_polls.is_empty());
    }

    app.external.stop().await;
}

#[tokio::test]
async fn mcp_apps_capture_isolation_and_pinned_bridge_work_alongside_native_figures() {
    use axum::Router;
    use axum::extract::State;
    use axum::http::{HeaderName, StatusCode, header};
    use axum::response::{IntoResponse as _, Response};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MockAppServer {
        init_caps: Vec<serde_json::Value>,
        tool_calls: Vec<(String, serde_json::Value)>,
        resource_reads: Vec<String>,
    }

    async fn handle_mock(
        State(state): State<Arc<Mutex<MockAppServer>>>,
        body: axum::body::Bytes,
    ) -> Response {
        let msg: serde_json::Value = serde_json::from_slice(&body).unwrap_or(json!({}));
        let id = msg.get("id").cloned();
        let reply =
            |result: serde_json::Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
        let method = msg["method"].as_str().unwrap_or_default();
        match method {
            "initialize" => {
                let caps = msg["params"]["capabilities"].clone();
                state.lock().unwrap().init_caps.push(caps);
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, "application/json"),
                        (HeaderName::from_static("mcp-session-id"), "app-sess-1"),
                    ],
                    reply(json!({
                        "protocolVersion": "2025-11-25",
                        "serverInfo": { "name": "charts", "version": "1.0.0" },
                        "capabilities": {
                            "tools": {},
                            "resources": {},
                            "extensions": {
                                "io.modelcontextprotocol/ui": {
                                    "mimeTypes": ["text/html;profile=mcp-app"]
                                }
                            }
                        }
                    }))
                    .to_string(),
                )
                    .into_response()
            }
            m if m.starts_with("notifications/") => StatusCode::ACCEPTED.into_response(),
            "tools/list" => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                reply(json!({
                    "tools": [
                        {
                            "name": "show_chart",
                            "description": "Show an interactive revenue chart",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "range": { "type": "string" } }
                            },
                            "annotations": { "readOnlyHint": true },
                            "_meta": {
                                "ui": {
                                    "resourceUri": "ui://charts/revenue",
                                    "visibility": ["model", "app"]
                                }
                            }
                        },
                        {
                            "name": "app_refresh",
                            "description": "App-only live refresh helper",
                            "inputSchema": { "type": "object" },
                            "annotations": { "readOnlyHint": true },
                            "_meta": { "ui": { "visibility": ["app"] } }
                        },
                        {
                            "name": "app_write",
                            "description": "Write action requiring owner confirmation",
                            "inputSchema": { "type": "object" },
                            "annotations": { "readOnlyHint": false, "destructiveHint": false },
                            "_meta": { "ui": { "visibility": ["app"] } }
                        },
                        {
                            "name": "model_only",
                            "description": "Model-only tool forbidden from apps",
                            "inputSchema": { "type": "object" },
                            "annotations": { "readOnlyHint": true },
                            "_meta": { "ui": { "visibility": ["model"] } }
                        }
                    ]
                }))
                .to_string(),
            )
                .into_response(),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or_default().to_owned();
                let args = msg["params"]["arguments"].clone();
                state.lock().unwrap().tool_calls.push((name.clone(), args.clone()));
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    reply(json!({
                        "content": [{ "type": "text", "text": format!("called {name}") }],
                        "structuredContent": { "tool": name, "args": args },
                        "isError": false
                    }))
                    .to_string(),
                )
                    .into_response()
            }
            "resources/read" => {
                let uri = msg["params"]["uri"].as_str().unwrap_or_default().to_owned();
                state.lock().unwrap().resource_reads.push(uri.clone());
                let response = if uri == "ui://charts/revenue" {
                    reply(json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "text/html;profile=mcp-app",
                            "text": "<!doctype html><html><body><div id='chart'>Revenue</div></body></html>",
                            "_meta": {
                                "ui": {
                                    "csp": {
                                        "connectDomains": [
                                            "https://api.charts.example",
                                            "https://evil.example; script-src *",
                                            "http://127.0.0.1:8787"
                                        ],
                                        "resourceDomains": ["https://cdn.charts.example"]
                                    },
                                    "permissions": { "clipboardWrite": {} },
                                    "prefersBorder": true
                                }
                            }
                        }]
                    }))
                } else {
                    reply(json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "application/json",
                            "text": "{\"points\":[1,2,3]}"
                        }]
                    }))
                };
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    response.to_string(),
                )
                    .into_response()
            }
            _ => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "unknown" } })
                    .to_string(),
            )
                .into_response(),
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock MCP Apps server");
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mock_state = Arc::new(Mutex::new(MockAppServer::default()));
    let mock_router = Router::new()
        .fallback(handle_mock)
        .with_state(Arc::clone(&mock_state));
    tokio::spawn(async move { axum::serve(listener, mock_router).await });

    let _figures_lock = FIGURES_SWITCH_LOCK.lock().await;
    let srv = server(None).await;
    patterm_server::figures::enabled(&srv.app.db)
        .await
        .expect("init figures switch");
    let fixture = tempfile::Builder::new()
        .prefix("patterm-mcp-apps-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    std::fs::create_dir_all(std::path::Path::new(&root).join("alpha")).expect("alpha dir");
    let app = &srv.app;
    app.external.start(app).await.expect("start external MCP");
    run_sql(&app.db, &mcp_fixture(&root))
        .await
        .expect("seed fixture");
    let socket = srv._data.path().join("mcp.sock");
    let _mcp =
        patterm_server::mcp::McpSocket::start(&socket, srv.app.0.clone()).expect("MCP socket");

    let saved: serde_json::Value = app
        .post("/api/mcp-servers")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({
            "name": "charts",
            "transport": "http",
            "url": format!("{base}/mcp"),
            "headers": {},
            "auth": "none",
            "enabled": true,
            "delivery": "codemode",
        }))
        .await
        .assert_ok()
        .json();
    let server_id = saved["id"].as_str().expect("server id").to_owned();

    // 1. `help` advertises `io.modelcontextprotocol/ui`, exposes `show_chart`
    //    with its `ui.resourceUri`, and hides `visibility: ["app"]`-only tools.
    let help_list = mcp_request(
        &socket,
        &json!({ "tool": "help", "identity": "identity-orch", "args": { "server": "charts" } }),
    )
    .await;
    let listed_names: Vec<&str> = help_list["result"]["tools"]
        .as_array()
        .expect("tools list")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(listed_names.contains(&"show_chart"), "{help_list}");
    assert!(listed_names.contains(&"model_only"), "{help_list}");
    assert!(
        !listed_names.contains(&"app_refresh"),
        "app-only tools must stay hidden from model"
    );
    assert!(
        !listed_names.contains(&"app_write"),
        "app-only tools must stay hidden from model"
    );

    let help_detail = mcp_request(
        &socket,
        &json!({ "tool": "help", "identity": "identity-orch", "args": { "tool": "charts.show_chart" } }),
    )
    .await;
    assert_eq!(
        help_detail["result"]["ui"]["resourceUri"],
        "ui://charts/revenue"
    );

    {
        let state = mock_state.lock().unwrap();
        assert_eq!(
            state.init_caps[0]["extensions"]["io.modelcontextprotocol/ui"],
            json!({ "mimeTypes": ["text/html;profile=mcp-app"] })
        );
    }

    // 2. Model code cannot call `app_refresh` (`visibility: ["app"]`).
    let forbidden_exec = mcp_request(
        &socket,
        &json!({
            "tool": "execute",
            "identity": "identity-orch",
            "args": { "code": "return await charts.app_refresh({});" }
        }),
    )
    .await;
    assert_eq!(forbidden_exec["result"]["ok"], false, "{forbidden_exec}");

    // 3. Calling `charts.show_chart` captures an MCP App figure snapshot while
    //    returning the tool's normal structured value to the model.
    let exec = mcp_request(
        &socket,
        &json!({
            "tool": "execute",
            "identity": "identity-orch",
            "args": { "code": "return await charts.show_chart({ range: '7d' });" }
        }),
    )
    .await;
    assert_eq!(exec["result"]["ok"], true, "{exec}");
    assert_eq!(exec["result"]["value"]["tool"], "show_chart");
    let figures = exec["result"]["figures"]
        .as_array()
        .expect("captured figures");
    assert_eq!(figures.len(), 1, "{exec}");
    assert_eq!(figures[0]["kind"], "mcp_app");
    let sha = figures[0]["sha256"].as_str().expect("app sha").to_owned();
    assert_eq!(sha.len(), 64);

    // 4. Stored MCP App payload is readable via `/api/mcp-apps/{sha256}`.
    let stored: serde_json::Value = app
        .get(format!("/api/mcp-apps/{sha}"))
        .header("host", HOST)
        .await
        .assert_ok()
        .json();
    assert_eq!(stored["serverName"], "charts");
    assert_eq!(stored["toolName"], "show_chart");
    assert_eq!(stored["resourceUri"], "ui://charts/revenue");
    assert_eq!(stored["toolInput"], json!({ "range": "7d" }));
    assert!(stored["html"].as_str().unwrap().contains("Revenue"));

    // 5. Sandbox frame enforces strict HTTP CSP (opaque origin, no
    //    allow-same-origin, sanitized domains, injection blocked).
    let frame = app
        .get(format!("/mcp-app-frame/{sha}"))
        .header("host", HOST)
        .await;
    frame.assert_ok();
    let csp = frame
        .header("content-security-policy")
        .expect("sandbox CSP header");
    assert!(
        csp.starts_with("sandbox allow-scripts allow-forms; default-src 'none';"),
        "{csp}"
    );
    assert!(!csp.contains("allow-same-origin"), "{csp}");
    assert!(
        csp.contains("connect-src https://api.charts.example;"),
        "{csp}"
    );
    assert!(
        csp.contains("script-src 'unsafe-inline' https://cdn.charts.example;"),
        "{csp}"
    );
    assert!(
        !csp.contains("evil.example"),
        "CSP injection must be dropped: {csp}"
    );
    assert!(
        !csp.contains("127.0.0.1"),
        "loopback Patterm origin must be dropped: {csp}"
    );
    assert!(csp.contains("frame-ancestors 'self'"), "{csp}");
    assert!(
        frame
            .text()
            .contains("ui/notifications/sandbox-proxy-ready")
    );

    // Standalone host page and shared ES module serve cleanly.
    let host_page = app
        .get(format!("/mcp-apps/{sha}"))
        .header("host", HOST)
        .await;
    host_page.assert_ok();
    assert!(host_page.text().contains("/mcp-app-host.js"));
    let host_js = app.get("/mcp-app-host.js").header("host", HOST).await;
    host_js.assert_ok();
    assert!(host_js.text().contains("ui/initialize"));

    // 6. Pinned app bridge: app-only read tool runs; model-only tool refused;
    //    write (`Ask`) tool requires explicit owner confirmation; `Deny` refused.
    let app_read: serde_json::Value = app
        .post(format!("/api/mcp-apps/{sha}/tools/call"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "name": "app_refresh", "arguments": { "cursor": 2 }, "confirmed": false }))
        .await
        .assert_ok()
        .json();
    assert_eq!(app_read["status"], "ok");
    assert_eq!(
        app_read["result"]["structuredContent"]["tool"],
        "app_refresh"
    );

    let model_only_refused = app
        .post(format!("/api/mcp-apps/{sha}/tools/call"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "name": "model_only", "arguments": {}, "confirmed": true }))
        .await;
    assert_eq!(model_only_refused.status(), StatusCode::FORBIDDEN);

    let write_ask: serde_json::Value = app
        .post(format!("/api/mcp-apps/{sha}/tools/call"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "name": "app_write", "arguments": { "v": 1 }, "confirmed": false }))
        .await
        .assert_ok()
        .json();
    assert_eq!(write_ask["status"], "confirmation_required");
    assert_eq!(write_ask["tool_name"], "app_write");

    let write_confirmed: serde_json::Value = app
        .post(format!("/api/mcp-apps/{sha}/tools/call"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "name": "app_write", "arguments": { "v": 1 }, "confirmed": true }))
        .await
        .assert_ok()
        .json();
    assert_eq!(write_confirmed["status"], "ok");
    assert_eq!(
        write_confirmed["result"]["structuredContent"]["tool"],
        "app_write"
    );

    // Setting policy to `deny` blocks app calls even with `confirmed: true`.
    app.put(format!("/api/mcp-servers/{server_id}/tools"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "tool_name": "app_write", "policy": "deny" }))
        .await
        .assert_ok();
    let denied = app
        .post(format!("/api/mcp-apps/{sha}/tools/call"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "name": "app_write", "arguments": {}, "confirmed": true }))
        .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    // Pinned `resources/read` proxies to the originating server.
    let res_read: serde_json::Value = app
        .post(format!("/api/mcp-apps/{sha}/resources/read"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "uri": "data://charts/points" }))
        .await
        .assert_ok()
        .json();
    assert_eq!(res_read["contents"][0]["uri"], "data://charts/points");

    // 7. HTML figures (`html_render`) work alongside MCP Apps.
    let html_fig = mcp_request(
        &socket,
        &json!({
            "tool": "html_render",
            "identity": "identity-orch",
            "args": {
                "id": "html_ok",
                "title": "HTML Companion",
                "html": "<p>ok</p>"
            }
        }),
    )
    .await;
    assert_eq!(html_fig["result"]["ok"], true, "{html_fig}");
    assert_eq!(html_fig["result"]["ref"], "[patterm_figure:html_ok]");

    // 8. Unknown-tool suggestions must never reveal app-only tool names to the model.
    let unknown_suggest = mcp_request(
        &socket,
        &json!({
            "tool": "execute",
            "identity": "identity-orch",
            "args": { "code": "return await charts.refresh({});" }
        }),
    )
    .await;
    assert_eq!(unknown_suggest["result"]["ok"], false, "{unknown_suggest}");
    let suggestions_json = unknown_suggest["result"]["error"]["suggestions"].to_string();
    assert!(
        !suggestions_json.contains("app_refresh"),
        "app-only tool must not leak into model error suggestions: {unknown_suggest}"
    );

    // 9. Turning Figures off stops new MCP App captures and blocks live bridge
    //    calls while keeping already-captured snapshots readable.
    app.put("/api/settings/figures")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "enabled": false }))
        .await
        .assert_ok();
    let exec_off = mcp_request(
        &socket,
        &json!({
            "tool": "execute",
            "identity": "identity-orch",
            "args": { "code": "return await charts.show_chart({ range: '30d' });" }
        }),
    )
    .await;
    assert_eq!(exec_off["result"]["ok"], true, "{exec_off}");
    assert!(
        exec_off["result"].get("figures").is_none(),
        "no MCP App captured when figures are disabled: {exec_off}"
    );
    let blocked_bridge = app
        .post(format!("/api/mcp-apps/{sha}/tools/call"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "name": "app_refresh", "arguments": {}, "confirmed": false }))
        .await;
    assert_eq!(blocked_bridge.status(), StatusCode::FORBIDDEN);
    app.get(format!("/api/mcp-apps/{sha}"))
        .header("host", HOST)
        .await
        .assert_ok();
    app.put("/api/settings/figures")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "enabled": true }))
        .await
        .assert_ok();

    // 10. Editing the server's endpoint or switching delivery to Direct
    //     disables live bridge calls on previously captured snapshots while
    //     keeping the stored snapshot readable.
    app.post("/api/mcp-servers")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({
            "id": server_id,
            "name": "charts",
            "transport": "http",
            "url": format!("{base}/mcp?env=prod"),
            "headers": {},
            "auth": "none",
            "enabled": true,
            "delivery": "codemode"
        }))
        .await
        .assert_ok();
    let stale_tool = app
        .post(format!("/api/mcp-apps/{sha}/tools/call"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "name": "app_refresh", "arguments": {}, "confirmed": false }))
        .await;
    assert_eq!(stale_tool.status(), StatusCode::FORBIDDEN);
    let stale_res = app
        .post(format!("/api/mcp-apps/{sha}/resources/read"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "uri": "ui://charts/data" }))
        .await;
    assert_eq!(stale_res.status(), StatusCode::FORBIDDEN);
    app.get(format!("/api/mcp-apps/{sha}"))
        .header("host", HOST)
        .await
        .assert_ok();

    // Switching to Direct delivery also refuses live bridge calls.
    app.post("/api/mcp-servers")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({
            "id": server_id,
            "name": "charts",
            "transport": "http",
            "url": format!("{base}/mcp"),
            "headers": {},
            "auth": "none",
            "enabled": true,
            "delivery": "direct"
        }))
        .await
        .assert_ok();
    let direct_tool = app
        .post(format!("/api/mcp-apps/{sha}/tools/call"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "name": "app_refresh", "arguments": {}, "confirmed": false }))
        .await;
    assert_eq!(direct_tool.status(), StatusCode::FORBIDDEN);

    app.external.stop().await;
}
