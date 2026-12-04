//! The hub and connections against the in-process mock.

#![allow(clippy::unwrap_used)]

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use patterm_mcp_client::hub::normalise;
use patterm_mcp_client::{
    Auth, ConnectOptions, Delivery, Hub, HubOptions, ServerConfig, Tokens, TokensOptions,
    Transport, probe,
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
            env: BTreeMap::from([("OWN".to_owned(), "own".to_owned())]),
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
    assert!(error.contains("base-own"), "{error}");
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

/// A server's configured secret, echoed back in an HTTP error body, a
/// JSON-RPC error and stderr, never reaches Test's result or the logs
/// under the filter the server runs with (`patterm-server`'s
/// `log_filter`). The address shown loses its query.
#[tokio::test]
async fn test_errors_never_quote_a_configured_secret() {
    const SECRET: &str = "sentinel-0f3c9a";
    let logs = Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("info,rmcp::transport::worker=off")
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    // Answers every request 500, quoting the secret.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut read = Vec::new();
            let mut buffer = [0u8; 4096];
            while let Ok(count) = socket.read(&mut buffer).await {
                read.extend_from_slice(&buffer[..count]);
                let text = String::from_utf8_lossy(&read);
                let length = text
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|n| n.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                if count == 0
                    || text
                        .find("\r\n\r\n")
                        .is_some_and(|end| read.len() >= end + 4 + length)
                {
                    break;
                }
            }
            let body = format!("upstream rejected key {SECRET}");
            let reply = format!(
                "HTTP/1.1 500 Internal Server Error\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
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
            headers: BTreeMap::from([("X-Api-Key".to_owned(), SECRET.to_owned())]),
            auth: Auth::None,
        },
        enabled: false,
        delivery: Delivery::Codemode,
    };
    // Replies to `initialize` with a JSON-RPC error and exits.
    let script = r#"read -r line
id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32001,"message":"invalid key %s"}}\n' "$id" "$KEY"
echo "auth failed for $KEY" >&2
sleep 1"#;
    let stdio = ServerConfig {
        id: "stdio".to_owned(),
        name: "Local".to_owned(),
        transport: Transport::Stdio {
            command: "sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned()],
            env: BTreeMap::from([("KEY".to_owned(), SECRET.to_owned())]),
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

    let mut errors = Vec::new();
    for server in [
        http(format!("http://{address}/mcp?key={SECRET}")),
        http(format!("http://{closed}/mcp?key={SECRET}")),
        stdio,
    ] {
        let tokens = Tokens::new(Arc::new(MemoryStore::default()), servers(server.clone()));
        errors.push(
            probe(&server, &tokens, &options)
                .await
                .unwrap_err()
                .to_string(),
        );
    }
    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    for text in errors.iter().chain([&logs]) {
        assert!(!text.contains(SECRET), "{text}");
    }
    assert!(errors[0].contains("HTTP 500"), "{}", errors[0]);
    assert!(
        errors[1].contains(&format!("http://{closed}/mcp")),
        "{}",
        errors[1]
    );
    assert!(
        errors[2].contains("-32001") && errors[2].contains("invalid key [redacted]"),
        "{}",
        errors[2]
    );
    assert!(
        errors[2].contains("auth failed for [redacted]"),
        "{}",
        errors[2]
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
