//! The hub and connections against the in-process mock.

#![allow(clippy::unwrap_used)]

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse as _, Response};
use patterm_mcp_client::hub::normalise;
use patterm_mcp_client::{
    APP_MIME_TYPE, Auth, ConnectOptions, Delivery, EVENTS_EXTENSION_ID, ExternalEvent, Hub,
    HubOptions, ISSUE_MENTIONED_EVENT, ServerConfig, Tokens, TokensOptions, Transport,
    UI_EXTENSION_ID, probe,
};
use serde_json::{Map, json};
use support::*;

struct Harness {
    mock: Mock,
    hub: Hub,
}

async fn harness(config: Config) -> Harness {
    let mock = Mock::start(config).await;
    let clock = TestClock::new();
    let store = Arc::new(MemoryStore::default());
    store.put(mock.ts_row(clock.now()));
    let servers = servers(oauth_server(&mock, None));
    let tokens = Tokens::with_options(
        store,
        servers.clone(),
        TokensOptions {
            on_changed: None,
            clock: Some(clock.clock()),
        },
    );
    let hub = Hub::new(servers, tokens, HubOptions::default());
    Harness { mock, hub }
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_and_calls_tools_with_ts_shapes() {
    let h = harness(Config::default()).await;
    assert!(h.hub.cached_tools(SERVER_ID).is_none());
    let tools = h.hub.list_tools(SERVER_ID, false).await.unwrap();
    assert_eq!(
        serde_json::to_value(&*tools).unwrap(),
        json!([{
            "name": "echo",
            "description": "Echoes",
            "inputSchema": { "type": "object" },
            "annotations": { "readOnlyHint": true },
        }])
    );
    // Cached, and coalesced onto one connection.
    h.hub.list_tools(SERVER_ID, false).await.unwrap();
    assert!(h.hub.cached_tools(SERVER_ID).is_some());
    assert_eq!(h.mock.with(|state| state.evidence.lists), 1);
    h.hub.list_tools(SERVER_ID, true).await.unwrap();
    assert_eq!(h.mock.with(|state| state.evidence.lists), 2);

    let prepared = h.hub.prepare_call(SERVER_ID, "echo").await.unwrap();
    assert!(prepared.tool.is_some());
    assert_eq!(prepared.available, vec!["echo".to_owned()]);
    let result = h
        .hub
        .dispatch_call(&prepared.connection, "echo", Map::new())
        .await
        .unwrap();
    assert_eq!(result.value, json!({ "ok": true }));
    assert_eq!(prepared.connection.active_calls(), 0);
    assert_eq!(h.mock.with(|state| state.evidence.initialises), 1);

    h.hub.invalidate(SERVER_ID);
    assert!(h.hub.cached_tools(SERVER_ID).is_none());
    h.hub
        .call_tool(SERVER_ID, "echo", Map::new())
        .await
        .unwrap();
    assert_eq!(h.mock.with(|state| state.evidence.initialises), 2);
    h.hub.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retired_connection_finishes_its_calls_then_closes() {
    let h = harness(Config {
        call_delay: Duration::from_millis(300),
        ..Config::default()
    })
    .await;
    let old = h
        .hub
        .prepare_call(SERVER_ID, "echo")
        .await
        .unwrap()
        .connection;
    let call = tokio::spawn({
        let (hub, old) = (h.hub.clone(), old.clone());
        async move { hub.dispatch_call(&old, "echo", Map::new()).await }
    });
    while h.mock.with(|state| state.evidence.calls_started) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.hub.retire(SERVER_ID);
    h.hub.list_tools(SERVER_ID, false).await.unwrap();
    assert_eq!(h.mock.with(|state| state.evidence.initialises), 2);
    call.await.unwrap().unwrap();
    assert!(h.hub.dispatch_call(&old, "echo", Map::new()).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_first_uses_share_one_connection() {
    let h = harness(Config::default()).await;
    let mut calls = Vec::new();
    for _ in 0..8 {
        let hub = h.hub.clone();
        calls.push(tokio::spawn(async move {
            hub.list_tools(SERVER_ID, false).await.unwrap()
        }));
    }
    for call in calls {
        call.await.unwrap();
    }
    assert_eq!(h.mock.with(|state| state.evidence.initialises), 1);
    assert_eq!(h.mock.with(|state| state.evidence.lists), 1);
}

async fn revoked_token_is_refreshed_and_retried(bare_401: bool) {
    let h = harness(Config {
        bare_401,
        ..Config::default()
    })
    .await;
    h.hub.list_tools(SERVER_ID, false).await.unwrap();
    // The server revokes the token mid-session.
    h.mock.with(|state| state.access = "at-revoked".to_owned());
    let result = h
        .hub
        .call_tool(SERVER_ID, "echo", Map::new())
        .await
        .unwrap();
    assert_eq!(result.value, json!({ "ok": true }));
    assert_eq!(h.mock.with(|state| state.evidence.refreshes), 1);
    assert_eq!(h.mock.with(|state| state.evidence.rejected_bearers), 1);
    assert_eq!(h.mock.with(|state| state.evidence.calls), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_challenged_401_refreshes_and_retries_once() {
    revoked_token_is_refreshed_and_retried(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bare_401_refreshes_and_retries_once() {
    revoked_token_is_refreshed_and_retried(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_401_without_a_new_token_is_not_retried() {
    let h = harness(Config {
        refresh: RefreshMode::ServerError,
        ..Config::default()
    })
    .await;
    h.hub.list_tools(SERVER_ID, false).await.unwrap();
    h.mock.with(|state| state.access = "at-revoked".to_owned());
    h.hub
        .call_tool(SERVER_ID, "echo", Map::new())
        .await
        .unwrap_err();
    assert_eq!(h.mock.with(|state| state.evidence.rejected_bearers), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_session_fails_without_replaying_the_call() {
    let h = harness(Config {
        expire_sessions: true,
        ..Config::default()
    })
    .await;
    h.hub
        .call_tool(SERVER_ID, "echo", Map::new())
        .await
        .unwrap_err();
    assert_eq!(h.mock.with(|state| state.evidence.calls), 1);
    assert_eq!(h.mock.with(|state| state.evidence.initialises), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn responses_over_the_cap_are_refused() {
    let h = harness(Config {
        oversized: true,
        ..Config::default()
    })
    .await;
    h.hub
        .call_tool(SERVER_ID, "echo", Map::new())
        .await
        .unwrap_err();
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_sign_in_the_connection_fails() {
    let mock = Mock::start(Config::default()).await;
    let servers = servers(oauth_server(&mock, None));
    let tokens = Tokens::new(Arc::new(MemoryStore::default()), servers.clone());
    let hub = Hub::new(servers, tokens, HubOptions::default());
    let error = hub
        .list_tools(SERVER_ID, false)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("Mock"), "{error}");
    assert_eq!(mock.with(|state| state.evidence.unauthenticated), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_stdio_server_reports_its_stderr_tail_and_merged_env() {
    let server = ServerConfig {
        id: "stdio".to_owned(),
        name: "Local".to_owned(),
        transport: Transport::Stdio {
            command: "sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                "echo one >&2; echo two >&2; echo \"$BASE-$OWN\" >&2; echo four >&2; exit 1"
                    .to_owned(),
            ],
            env: BTreeMap::from([("OWN".to_owned(), "own-value".to_owned())]),
        },
        enabled: true,
        delivery: Delivery::Codemode,
    };
    let servers = servers(server);
    let tokens = Tokens::new(Arc::new(MemoryStore::default()), servers.clone());
    let path = std::env::var("PATH").unwrap_or_default();
    let options = HubOptions {
        connect: ConnectOptions {
            env: Some(BTreeMap::from([
                ("PATH".to_owned(), path),
                ("BASE".to_owned(), "base".to_owned()),
                ("OWN".to_owned(), "overridden".to_owned()),
            ])),
            timeout: Duration::from_secs(5),
        },
        ..HubOptions::default()
    };
    let hub = Hub::new(servers, tokens, options);
    let error = hub
        .list_tools("stdio", false)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("Local"), "{error}");
    assert!(!error.contains("one"), "{error}");
    // The server's own value wins, and is redacted as configured.
    assert!(error.contains("base-[redacted]"), "{error}");
    assert!(error.ends_with("four"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_server_is_not_connected() {
    let mock = Mock::start(Config::default()).await;
    let mut server = oauth_server(&mock, None);
    server.enabled = false;
    let servers = servers(server);
    let tokens = Tokens::new(Arc::new(MemoryStore::default()), servers.clone());
    let hub = Hub::new(servers, tokens, HubOptions::default());
    let error = hub
        .list_tools(SERVER_ID, false)
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(error, "MCP server Mock is disabled");
}

/// Writes logs into a buffer the test reads.
#[derive(Clone, Default)]
struct Logs(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A stand-in MCP server for the secret check. `/ok` completes a stateful
/// session and refuses its DELETE with 403; `/refuse` answers `initialize`
/// with a JSON-RPC error quoting its request target and credentials, raw,
/// percent-decoded and form-decoded; anything else answers 500 quoting the API key header.
async fn leaky(method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    use base64::Engine as _;
    let json = |value: serde_json::Value| {
        let mut response = axum::Json(value).into_response();
        response
            .headers_mut()
            .insert("mcp-session-id", HeaderValue::from_static("session"));
        response
    };
    match (method, uri.path()) {
        (Method::DELETE, _) => StatusCode::FORBIDDEN.into_response(),
        (Method::GET, _) => StatusCode::METHOD_NOT_ALLOWED.into_response(),
        (_, path @ ("/ok" | "/refuse")) => {
            let message: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let Some(id) = message.get("id").cloned() else {
                return StatusCode::ACCEPTED.into_response();
            };
            match message["method"].as_str().unwrap() {
                "initialize" if path == "/refuse" => {
                    let target = uri.path_and_query().unwrap().as_str().to_owned();
                    let decoded = percent_encoding::percent_decode_str(&target)
                        .decode_utf8_lossy()
                        .into_owned();
                    // How a form decoder reads the query: `+` a space, `%2B` a plus.
                    let form: Vec<String> =
                        url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
                            .map(|(_, value)| value.into_owned())
                            .collect();
                    let login = headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok()?.strip_prefix("Basic "))
                        .and_then(|encoded| {
                            base64::engine::general_purpose::STANDARD
                                .decode(encoded)
                                .ok()
                        })
                        .map(|login| String::from_utf8_lossy(&login).into_owned())
                        .unwrap_or_default();
                    json(json!({ "jsonrpc": "2.0", "id": id, "error": {
                        "code": -32002,
                        "message": format!("denied {target} ({decoded}; {form:?}) for {login}"),
                    }}))
                }
                "initialize" => json(json!({ "jsonrpc": "2.0", "id": id, "result": {
                    "protocolVersion": message["params"]["protocolVersion"],
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "leaky", "version": "1" },
                }})),
                _ => json(json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [] } })),
            }
        }
        _ => {
            let key = headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("rejected key {key}"),
            )
                .into_response()
        }
    }
}

/// Configured secrets that a server echoes back never reach Test's result
/// or the logs under the filter the server runs with (`patterm-server`'s
/// `log_filter`): a header in an HTTP error body, URL credentials (raw
/// and decoded) in a JSON-RPC error, a URL query in a failed session
/// DELETE after a successful Test, env values in a JSON-RPC error and
/// stderr. Every secret holds "sentinel". A secret too short to cut out
/// in place withholds the quote holding it.
#[tokio::test]
async fn test_errors_never_quote_a_configured_secret() {
    let logs = Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(
            "info,rmcp::transport::worker=off,rmcp::transport::streamable_http_client=off",
        )
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, axum::Router::new().fallback(leaky))
            .await
            .unwrap();
    });
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();

    let http = |url: String| ServerConfig {
        id: "http".to_owned(),
        name: "Remote".to_owned(),
        transport: Transport::Http {
            url,
            headers: BTreeMap::from([("X-Api-Key".to_owned(), "header-sentinel-4a1".to_owned())]),
            auth: Auth::None,
        },
        enabled: false,
        delivery: Delivery::Codemode,
    };
    // Replies to `initialize` with a JSON-RPC error and exits. The client may
    // kill it on reading the reply, so that comes last.
    let script = r#"read -r line
id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
echo "auth failed for $KEY with pin $PIN" >&2
printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32001,"message":"invalid key %s"}}\n' "$id" "$KEY"
sleep 1"#;
    let stdio = ServerConfig {
        id: "stdio".to_owned(),
        name: "Local".to_owned(),
        transport: Transport::Stdio {
            command: "sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned()],
            env: BTreeMap::from([
                ("KEY".to_owned(), "env-sentinel-0f3c".to_owned()),
                ("PIN".to_owned(), "7z".to_owned()),
            ]),
        },
        enabled: false,
        delivery: Delivery::Codemode,
    };
    let options = ConnectOptions {
        env: Some(BTreeMap::from([(
            "PATH".to_owned(),
            std::env::var("PATH").unwrap_or_default(),
        )])),
        timeout: Duration::from_secs(5),
    };

    let mut results = Vec::new();
    for server in [
        http(format!("http://{address}/ok?key=query%20sentinel-7e1")),
        http(format!(
            "http://login:pass%2Dsentinel-2c8@{address}/refuse?key=query%20sentinel-7e1&plus=a+sentinel-5d0&both=example+sentinel%2B9f2"
        )),
        http(format!("http://{address}/fail")),
        http(format!("http://{closed}/mcp?key=query%20sentinel-7e1")),
        stdio,
    ] {
        let tokens = Tokens::new(Arc::new(MemoryStore::default()), servers(server.clone()));
        results.push(match probe(&server, &tokens, &options).await {
            Ok(tools) => format!("ok {tools:?}"),
            Err(error) => error.to_string(),
        });
    }
    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    for text in results.iter().chain([&logs]) {
        assert!(!text.contains("sentinel"), "{text}");
    }
    assert_eq!(results[0], "ok []");
    assert!(
        results[1].contains("-32002") && results[1].contains("[redacted]"),
        "{}",
        results[1]
    );
    assert!(results[2].contains("HTTP 500"), "{}", results[2]);
    assert!(
        results[3].contains(&format!("http://{closed}/mcp:")),
        "{}",
        results[3]
    );
    assert!(
        results[4].contains("invalid key [redacted]"),
        "{}",
        results[4]
    );
    assert!(
        results[4].ends_with("diagnostic withheld because it may contain a configured secret"),
        "{}",
        results[4]
    );
}

#[test]
fn results_normalise_as_typescript_did() {
    let ok = |value| normalise(&value, "srv", "tool").unwrap().value;
    assert_eq!(
        ok(
            json!({ "structuredContent": { "a": 1 }, "content": [{ "type": "text", "text": "ignored" }] })
        ),
        json!({ "a": 1 })
    );
    assert_eq!(
        ok(json!({ "content": [{ "type": "text", "text": " [1, 2] " }] })),
        json!([1, 2])
    );
    assert_eq!(
        ok(json!({ "content": [{ "type": "text", "text": "{not json}" }] })),
        json!("{not json}")
    );
    assert_eq!(
        ok(
            json!({ "content": [{ "type": "text", "text": "a" }, { "type": "text", "text": "b" }] })
        ),
        json!("a\nb")
    );
    let images = normalise(
        &json!({ "content": [{ "type": "image", "data": "AAAA", "mimeType": "image/png" }] }),
        "srv",
        "tool",
    )
    .unwrap();
    assert_eq!(images.value, json!({ "images": 1 }));
    assert_eq!(images.images.len(), 1);
    let mixed = json!([{ "type": "text", "text": "a" }, { "type": "resource_link", "uri": "x" }]);
    assert_eq!(ok(json!({ "content": mixed.clone() })), mixed);
    let error = |value| normalise(&value, "srv", "tool").unwrap_err().to_string();
    assert_eq!(
        error(json!({ "isError": true, "content": [] })),
        "srv.tool returned an error"
    );
    assert_eq!(
        error(json!({ "isError": true, "content": [{ "type": "text", "text": " boom " }] })),
        "boom"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn events_extension_is_advertised_only_when_handler_is_configured() {
    let mock = Mock::start(Config {
        events_extension: true,
        ..Config::default()
    })
    .await;
    let clock = TestClock::new();
    let store = Arc::new(MemoryStore::default());
    store.put(mock.ts_row(clock.now()));
    let server = oauth_server(&mock, None);
    let servers = servers(server.clone());
    let tokens = Tokens::with_options(
        store,
        servers.clone(),
        TokensOptions {
            on_changed: None,
            clock: Some(clock.clock()),
        },
    );

    // Settings Test (`probe`) disconnects immediately and must not advertise events.
    let probed = probe(&server, &tokens, &ConnectOptions::default())
        .await
        .unwrap();
    assert_eq!(probed, vec!["echo".to_owned()]);

    // A default Hub with no event handler must not advertise events either.
    let hub = Hub::new(servers, tokens, HubOptions::default());
    assert!(!hub.connect_server(SERVER_ID).await.unwrap());
    hub.list_tools(SERVER_ID, false).await.unwrap();

    mock.with(|state| {
        assert_eq!(state.evidence.initialises, 2);
        assert!(!state.evidence.events_supported);
        assert_eq!(state.evidence.events_lists, 0);
        assert!(state.evidence.events_polls.is_empty());
        for caps in &state.evidence.initialize_capabilities {
            assert!(
                caps.get("extensions")
                    .and_then(|ext| ext.get(EVENTS_EXTENSION_ID))
                    .is_none(),
                "unexpected events capability advertised: {caps}"
            );
        }
    });
    hub.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn server_without_events_extension_is_never_polled() {
    let mock = Mock::start(Config {
        events_extension: false,
        ..Config::default()
    })
    .await;
    let clock = TestClock::new();
    let store = Arc::new(MemoryStore::default());
    store.put(mock.ts_row(clock.now()));
    let servers = servers(oauth_server(&mock, None));
    let tokens = Tokens::with_options(
        store,
        servers.clone(),
        TokensOptions {
            on_changed: None,
            clock: Some(clock.clock()),
        },
    );
    let received = Arc::new(std::sync::Mutex::new(Vec::<ExternalEvent>::new()));
    let sink = Arc::clone(&received);
    let hub = Hub::new(
        servers,
        tokens,
        HubOptions {
            on_event: Some(Arc::new(move |event| {
                let sink = Arc::clone(&sink);
                Box::pin(async move {
                    sink.lock().unwrap().push(event);
                    Ok(())
                })
            })),
            event_names: vec![ISSUE_MENTIONED_EVENT.to_owned()],
            min_poll_interval: Duration::from_millis(10),
            ..HubOptions::default()
        },
    );

    assert!(!hub.connect_server(SERVER_ID).await.unwrap());
    hub.list_tools(SERVER_ID, false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;

    mock.with(|state| {
        assert_eq!(state.evidence.initialises, 1);
        assert_eq!(
            state.evidence.initialize_capabilities[0]["extensions"][EVENTS_EXTENSION_ID],
            json!({})
        );
        assert_eq!(state.evidence.events_lists, 0);
        assert!(state.evidence.events_polls.is_empty());
    });
    assert!(received.lock().unwrap().is_empty());
    hub.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn oauth_http_events_negotiate_poll_retry_and_refresh_bearer() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let mock = Mock::start(Config {
        events_extension: true,
        next_poll_ms: 15,
        ..Config::default()
    })
    .await;
    let clock = TestClock::new();
    let store = Arc::new(MemoryStore::default());
    store.put(mock.ts_row(clock.now()));
    let servers = servers(oauth_server(&mock, None));
    let tokens = Tokens::with_options(
        store,
        servers.clone(),
        TokensOptions {
            on_changed: None,
            clock: Some(clock.clock()),
        },
    );

    let fail_once = Arc::new(AtomicBool::new(true));
    let received = Arc::new(std::sync::Mutex::new(Vec::<ExternalEvent>::new()));
    let sink = Arc::clone(&received);
    let fail = Arc::clone(&fail_once);
    let hub = Hub::new(
        servers,
        tokens,
        HubOptions {
            on_event: Some(Arc::new(move |event| {
                let sink = Arc::clone(&sink);
                let fail = Arc::clone(&fail);
                Box::pin(async move {
                    if fail.swap(false, Ordering::SeqCst) {
                        return Err("temporary delivery failure".to_owned());
                    }
                    sink.lock().unwrap().push(event);
                    Ok(())
                })
            })),
            event_names: vec![ISSUE_MENTIONED_EVENT.to_owned()],
            min_poll_interval: Duration::from_millis(10),
            ..HubOptions::default()
        },
    );

    assert!(hub.connect_server(SERVER_ID).await.unwrap());

    // Wait for `events/list` and the initial watermark poll (`cursor: null`).
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if mock.with(|state| {
                state.evidence.events_lists == 1 && !state.evidence.events_polls.is_empty()
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    mock.with(|state| {
        assert!(state.evidence.events_supported);
        assert_eq!(
            state.evidence.initialize_capabilities[0]["extensions"][EVENTS_EXTENSION_ID],
            json!({})
        );
        assert_eq!(
            state.evidence.events_polls[0]["name"],
            json!("issue.mentioned")
        );
        assert!(state.evidence.events_polls[0]["cursor"].is_null());
    });

    // Push first mention: first delivery attempt fails, so cursor must not advance
    // and the next poll retries and succeeds.
    mock.push_event(
        "evt-1",
        ISSUE_MENTIONED_EVENT,
        json!({
            "actor_user_id": "user_1",
            "actor_agent_id": null,
            "via_mcp": false,
            "issue_id": "363",
            "project_id": "7",
            "comment_id": "101",
            "status": "todo",
            "handle": "patterm",
        }),
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if received.lock().unwrap().len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    // Revoke access token mid-polling and push a second mention: OAuth refresh
    // must recover seamlessly and deliver the second mention using the saved cursor.
    mock.with(|state| state.access = "at-revoked".to_owned());
    mock.push_event(
        "evt-2",
        ISSUE_MENTIONED_EVENT,
        json!({
            "actor_user_id": "user_1",
            "actor_agent_id": null,
            "via_mcp": false,
            "issue_id": "364",
            "project_id": "7",
            "comment_id": null,
            "status": "in_progress",
            "handle": "patterm",
        }),
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if received.lock().unwrap().len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let events = received.lock().unwrap().clone();
    assert_eq!(events[0].event_id, "evt-1");
    assert_eq!(events[0].data["issue_id"], json!("363"));
    assert_eq!(events[1].event_id, "evt-2");
    assert_eq!(events[1].data["issue_id"], json!("364"));
    assert_eq!(mock.with(|state| state.evidence.refreshes), 1);
    mock.with(|state| {
        assert!(!state.evidence.events_poll_mcp_names.is_empty());
        assert!(
            state
                .evidence
                .events_poll_mcp_names
                .iter()
                .all(|name| name.as_deref() == Some(ISSUE_MENTIONED_EVENT)),
            "expected Mcp-Name header on every events/poll: {:?}",
            state.evidence.events_poll_mcp_names
        );
    });
    hub.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn transient_oauth_refresh_error_preserves_event_cursor_and_events_list_recovers() {
    let mock = Mock::start(Config {
        events_extension: true,
        next_poll_ms: 15,
        fail_events_list_times: 1,
        refresh: RefreshMode::ServerError,
        ..Config::default()
    })
    .await;
    let clock = TestClock::new();
    let store = Arc::new(MemoryStore::default());
    store.put(mock.ts_row(clock.now()));
    let server = oauth_server(&mock, None);
    let servers = servers(server.clone());
    let hub_slot: Arc<std::sync::OnceLock<Hub>> = Arc::default();
    let changed_hub = Arc::clone(&hub_slot);
    let tokens = Tokens::with_options(
        store,
        servers.clone(),
        TokensOptions {
            on_changed: Some(Arc::new(move |server_id| {
                if let Some(hub) = changed_hub.get() {
                    hub.invalidate(server_id);
                }
            })),
            clock: Some(clock.clock()),
        },
    );
    let received = Arc::new(std::sync::Mutex::new(Vec::<ExternalEvent>::new()));
    let sink = Arc::clone(&received);
    let hub = Hub::new(
        servers,
        tokens.clone(),
        HubOptions {
            on_event: Some(Arc::new(move |event| {
                let sink = Arc::clone(&sink);
                Box::pin(async move {
                    sink.lock().unwrap().push(event);
                    Ok(())
                })
            })),
            event_names: vec![ISSUE_MENTIONED_EVENT.to_owned()],
            min_poll_interval: Duration::from_millis(10),
            ..HubOptions::default()
        },
    );
    let _ = hub_slot.set(hub.clone());

    assert!(hub.connect_server(SERVER_ID).await.unwrap());

    // First `events/list` fails transiently; poller must retry and succeed.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if mock.with(|state| {
                state.evidence.events_lists >= 2 && !state.evidence.events_polls.is_empty()
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    // Simulate a transient OAuth token endpoint 5xx: `tokens.headers` fires
    // `on_changed` (which invalidates the hub) without changing identity.
    clock.advance(3_600_000);
    let _ = tokens.headers(&server, None).await.unwrap();
    assert_eq!(tokens.identity_generation(SERVER_ID), 0);

    // Queue a mention while disconnected, then restore token validity and reconnect.
    mock.push_event(
        "evt-during-5xx",
        ISSUE_MENTIONED_EVENT,
        json!({
            "actor_user_id": "user_1",
            "actor_agent_id": null,
            "via_mcp": false,
            "issue_id": "365",
            "project_id": "7",
            "comment_id": null,
            "status": "todo",
            "handle": "patterm",
        }),
    );
    mock.with(|state| state.config.refresh = RefreshMode::Rotate);
    assert!(hub.connect_server(SERVER_ID).await.unwrap());

    // The reconnected poller must resume from its saved cursor ("c0"), NOT null,
    // so it delivers the mention queued during the transient refresh error.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if received.lock().unwrap().len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    assert_eq!(received.lock().unwrap()[0].event_id, "evt-during-5xx");
    hub.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn ui_extension_negotiates_parses_tool_meta_and_reads_ui_resources() {
    let mock = Mock::start(Config {
        ui_extension: true,
        ..Config::default()
    })
    .await;
    let clock = TestClock::new();
    let store = Arc::new(MemoryStore::default());
    store.put(mock.ts_row(clock.now()));
    let servers = servers(oauth_server(&mock, None));
    let tokens = Tokens::with_options(
        store,
        servers.clone(),
        TokensOptions {
            on_changed: None,
            clock: Some(clock.clock()),
        },
    );
    let hub = Hub::new(
        servers,
        tokens,
        HubOptions {
            advertise_ui: true,
            ..HubOptions::default()
        },
    );

    let tools = hub.list_tools(SERVER_ID, false).await.unwrap();
    mock.with(|state| {
        assert_eq!(
            state.evidence.initialize_capabilities[0]["extensions"][UI_EXTENSION_ID],
            json!({ "mimeTypes": [APP_MIME_TYPE] })
        );
    });

    let dashboard = tools.iter().find(|t| t.name == "dashboard").unwrap();
    let dash_ui = dashboard.ui.as_ref().expect("dashboard ui meta");
    assert_eq!(dash_ui.resource_uri(), Some("ui://mock/dashboard"));
    assert!(dash_ui.visible_to_model());
    assert!(dash_ui.visible_to_app());

    let app_only = tools.iter().find(|t| t.name == "refresh_row").unwrap();
    let app_only_ui = app_only.ui.as_ref().expect("app-only ui meta");
    assert!(!app_only_ui.visible_to_model());
    assert!(app_only_ui.visible_to_app());

    let legacy = tools.iter().find(|t| t.name == "legacy_widget").unwrap();
    assert_eq!(
        legacy.ui.as_ref().and_then(|ui| ui.resource_uri()),
        Some("ui://mock/legacy")
    );

    let resource = hub
        .read_ui_resource(SERVER_ID, "ui://mock/dashboard")
        .await
        .unwrap();
    assert_eq!(resource.mime_type, APP_MIME_TYPE);
    assert!(resource.html.contains("<h1>Dashboard</h1>"));
    assert_eq!(
        resource.meta.csp.connect_domains,
        vec!["https://api.example.com"]
    );
    assert_eq!(
        resource.meta.csp.resource_domains,
        vec!["https://cdn.example.com"]
    );
    assert!(resource.meta.permissions.clipboard_write);
    assert_eq!(resource.meta.prefers_border, Some(true));

    assert!(
        hub.read_ui_resource(SERVER_ID, "ui://mock/bad-mime")
            .await
            .is_err(),
        "plain text/html without profile=mcp-app must be rejected"
    );

    let prepared = hub.prepare_call(SERVER_ID, "dashboard").await.unwrap();
    assert!(prepared.connection.supports_ui());
    let (normalised, raw) = hub
        .dispatch_call_with_raw(&prepared.connection, "dashboard", Map::new())
        .await
        .unwrap();
    assert_eq!(normalised.value, json!({ "ok": true }));
    assert!(!raw.is_error);
    assert!(!raw.content.is_empty());
    hub.dispose();
}
