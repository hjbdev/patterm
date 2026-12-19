//! `patterm-mcp --mcp-bridge` against in-process mocks: a Streamable HTTP
//! MCP server and a Patterm helper socket, both on throwaway addresses with
//! synthetic data.

#![cfg(unix)]
#![expect(clippy::unwrap_used, reason = "tests")]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    headers: HashMap<String, String>,
    body: Option<Value>,
}

impl Recorded {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    fn rpc_method(&self) -> Option<&str> {
        self.body.as_ref()?.get("method")?.as_str()
    }
}

#[derive(Default)]
struct ServerState {
    requests: Vec<Recorded>,
    /// The open GET stream, for messages the server starts.
    subscription: Option<TcpStream>,
    /// The harness's reply to the elicitation request.
    elicited: Option<Value>,
}

/// A Streamable HTTP MCP server. When `bearer` is set, requests without
/// `Authorization: Bearer <bearer>` get a 401.
struct MockServer {
    url: String,
    state: Arc<(Mutex<ServerState>, Condvar)>,
}

impl MockServer {
    fn start(bearer: Option<&str>) -> Self {
        Self::start_with(bearer, false)
    }

    /// `drop_first_stream` ends the first GET stream after its first event.
    fn start_with(bearer: Option<&str>, drop_first_stream: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let state: Arc<(Mutex<ServerState>, Condvar)> = Arc::default();
        let bearer = bearer.map(|token| format!("Bearer {token}"));
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let state = Arc::clone(&shared);
                let bearer = bearer.clone();
                thread::spawn(move || handle(stream, &state, bearer.as_deref(), drop_first_stream));
            }
        });
        Self { url, state }
    }

    fn requests(&self) -> Vec<Recorded> {
        self.state.0.lock().unwrap().requests.clone()
    }

    fn wait_for(&self, what: impl Fn(&[Recorded]) -> bool) -> Vec<Recorded> {
        let (lock, changed) = &*self.state;
        let guard = lock.lock().unwrap();
        let (guard, timeout) = changed
            .wait_timeout_while(guard, WAIT, |state| !what(&state.requests))
            .unwrap();
        assert!(!timeout.timed_out(), "timed out; saw {:?}", guard.requests);
        guard.requests.clone()
    }
}

fn read_request(stream: &mut BufReader<TcpStream>) -> Option<Recorded> {
    let mut line = String::new();
    stream.read_line(&mut line).ok()?;
    let method = line.split_whitespace().next()?.to_owned();
    let mut headers = HashMap::new();
    loop {
        line.clear();
        stream.read_line(&mut line).ok()?;
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':')?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
    }
    let length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    stream.read_exact(&mut body).ok()?;
    let body = (!body.is_empty()).then(|| serde_json::from_slice(&body).unwrap());
    Some(Recorded {
        method,
        headers,
        body,
    })
}

fn respond(stream: &mut TcpStream, status: &str, headers: &[(&str, &str)], body: &str) {
    let mut out = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    out.push_str(body);
    let _ = stream.write_all(out.as_bytes());
}

fn start_sse(stream: &mut TcpStream) {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    stream.write_all(head.as_bytes()).unwrap();
}

fn event(stream: &mut TcpStream, message: &Value) {
    // Split across two data lines, as a server may, to exercise joining.
    let text = serde_json::to_string_pretty(message).unwrap();
    let (first, rest) = text.split_once('\n').unwrap_or((&text, ""));
    let mut out = format!("data: {first}\n");
    if !rest.is_empty() {
        out.push_str(&format!("data: {}\n", rest.replace('\n', " ")));
    }
    out.push('\n');
    stream.write_all(out.as_bytes()).unwrap();
    stream.flush().unwrap();
}

fn handle(
    stream: TcpStream,
    state: &Arc<(Mutex<ServerState>, Condvar)>,
    bearer: Option<&str>,
    drop_first_stream: bool,
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut stream = stream;
    let Some(request) = read_request(&mut reader) else {
        return;
    };
    let (lock, changed) = &**state;
    {
        lock.lock().unwrap().requests.push(request.clone());
        changed.notify_all();
    }
    if let Some(bearer) = bearer
        && request.header("authorization") != Some(bearer)
    {
        return respond(&mut stream, "401 Unauthorized", &[], "expired");
    }
    let json_type = [("Content-Type", "application/json")];
    match request.method.as_str() {
        "GET" => {
            start_sse(&mut stream);
            // An event ID primes the stream for resumption.
            stream.write_all(b"id: prime-1\ndata:\n\n").unwrap();
            let mut guard = lock.lock().unwrap();
            let gets = guard.requests.iter().filter(|r| r.method == "GET").count();
            if drop_first_stream && gets == 1 {
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            guard.subscription = Some(stream);
            return;
        }
        "DELETE" => return respond(&mut stream, "200 OK", &[], ""),
        _ => {}
    }
    let body = request.body.clone().unwrap();
    let id = body.get("id").cloned();
    match (request.rpc_method(), id) {
        (Some("initialize"), Some(id)) => {
            let reply = json!({ "jsonrpc": "2.0", "id": id, "result": {
                "protocolVersion": "2025-11-25",
                "capabilities": { "resources": { "subscribe": true } },
                "serverInfo": { "name": "mock", "version": "1" }
            }});
            let headers = [json_type[0], ("Mcp-Session-Id", "session-synthetic-1")];
            respond(&mut stream, "200 OK", &headers, &reply.to_string());
        }
        (Some("tools/list"), Some(id)) => {
            start_sse(&mut stream);
            event(
                &mut stream,
                &json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [] } }),
            );
            let _ = stream.shutdown(Shutdown::Both);
        }
        (Some("resources/subscribe"), Some(id)) => {
            let reply = json!({ "jsonrpc": "2.0", "id": id, "result": {} });
            respond(&mut stream, "200 OK", &json_type, &reply.to_string());
            let uri = body["params"]["uri"].clone();
            let mut guard = lock.lock().unwrap();
            if let Some(subscription) = guard.subscription.as_mut() {
                let update = json!({ "jsonrpc": "2.0", "method": "notifications/resources/updated", "params": { "uri": uri } });
                event(subscription, &update);
            }
        }
        (Some("tools/call"), Some(id)) => {
            // Asks the harness a question mid-call, then answers with what
            // it said.
            start_sse(&mut stream);
            event(
                &mut stream,
                &json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": { "progressToken": "p1", "progress": 1 } }),
            );
            event(
                &mut stream,
                &json!({ "jsonrpc": "2.0", "id": "elicit-1", "method": "elicitation/create", "params": {
                    "message": "Pick a colour",
                    "requestedSchema": { "type": "object", "properties": { "colour": { "type": "string" } } }
                }}),
            );
            let guard = lock.lock().unwrap();
            let (guard, _) = changed
                .wait_timeout_while(guard, WAIT, |state| state.elicited.is_none())
                .unwrap();
            let answer = guard.elicited.clone().unwrap_or(Value::Null);
            drop(guard);
            event(
                &mut stream,
                &json!({ "jsonrpc": "2.0", "id": id, "result": {
                    "content": [{ "type": "text", "text": answer["result"]["content"]["colour"].clone() }]
                }}),
            );
            let _ = stream.shutdown(Shutdown::Both);
        }
        (Some(_), Some(id)) => {
            let reply = json!({ "jsonrpc": "2.0", "id": id, "result": {} });
            respond(&mut stream, "200 OK", &json_type, &reply.to_string());
        }
        (None, Some(Value::String(id))) if id == "elicit-1" => {
            let mut guard = lock.lock().unwrap();
            guard.elicited = Some(body);
            changed.notify_all();
            drop(guard);
            respond(&mut stream, "202 Accepted", &[], "");
        }
        _ => respond(&mut stream, "202 Accepted", &[], ""),
    }
}

/// Patterm's helper socket, answering `mcp-endpoint` with `url` and the
/// current headers. A lookup that names a `rejected` bearer gets `refreshed`.
struct MockHelper {
    path: PathBuf,
    rejected: Arc<Mutex<Vec<Value>>>,
    /// Answers every lookup instead, when set.
    failure: Arc<Mutex<Option<Value>>>,
    _dir: tempfile::TempDir,
}

impl MockHelper {
    fn start(url: &str, bearer: &str, refreshed: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let rejected: Arc<Mutex<Vec<Value>>> = Arc::default();
        let failure: Arc<Mutex<Option<Value>>> = Arc::default();
        let failing = Arc::clone(&failure);
        let current = Arc::new(Mutex::new(format!("Bearer {bearer}")));
        let (url, refreshed) = (url.to_owned(), format!("Bearer {refreshed}"));
        let seen = Arc::clone(&rejected);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let (url, refreshed) = (url.clone(), refreshed.clone());
                let (seen, current) = (Arc::clone(&seen), Arc::clone(&current));
                let failing = Arc::clone(&failing);
                thread::spawn(move || {
                    let mut writer = stream.try_clone().unwrap();
                    for line in BufReader::new(stream).lines() {
                        let Ok(line) = line else { return };
                        let request: Value = serde_json::from_str(&line).unwrap();
                        assert_eq!(request["version"], 2);
                        assert_eq!(request["op"], "mcp-endpoint");
                        assert_eq!(request["server"], "server-synthetic");
                        assert_eq!(request["identity"], "identity-synthetic");
                        if !request["rejected"].is_null() {
                            seen.lock().unwrap().push(request["rejected"].clone());
                            *current.lock().unwrap() = refreshed.clone();
                        }
                        if let Some(mut reply) = failing.lock().unwrap().clone() {
                            reply["id"] = request["id"].clone();
                            writeln!(writer, "{reply}").unwrap();
                            continue;
                        }
                        let authorization = current.lock().unwrap().clone();
                        let reply = json!({ "id": request["id"], "result": {
                            "url": url,
                            "headers": { "Authorization": authorization, "X-Static": "static-synthetic" }
                        }});
                        writeln!(writer, "{reply}").unwrap();
                    }
                });
            }
        });
        Self {
            path,
            rejected,
            failure,
            _dir: dir,
        }
    }
}

struct Harness {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
}

impl Harness {
    fn start(helper: &MockHelper) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_patterm-mcp"))
            .args(["--mcp-bridge", "server-synthetic"])
            .env("PATTERM_MCP_SOCKET", &helper.path)
            .env("PATTERM_MCP_IDENTITY", "identity-synthetic")
            .env_remove("PATTERM_MCP_IDENTITY_FILE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                let _ = tx.send(serde_json::from_str(&line).unwrap());
            }
        });
        let stdin = child.stdin.take();
        Self {
            child,
            stdin,
            lines,
        }
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn next(&self) -> Value {
        self.lines
            .recv_timeout(WAIT)
            .expect("a message from the bridge")
    }

    fn initialize(&mut self) {
        self.send(
            &json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-11-25", "capabilities": { "elicitation": {} },
                "clientInfo": { "name": "harness", "version": "1" }
            }}),
        );
        let reply = self.next();
        assert_eq!(reply["id"], 0);
        assert_eq!(reply["result"]["protocolVersion"], "2025-11-25");
        self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    }

    /// Closes stdin and waits for the bridge to exit.
    fn close(mut self) {
        drop(self.stdin.take());
        for _ in 0..100 {
            if self.child.try_wait().unwrap().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        panic!("the bridge did not exit after stdin closed");
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn relays_both_ways_with_session_headers() {
    let server = MockServer::start(None);
    let helper = MockHelper::start(&server.url, "token-synthetic", "token-synthetic");
    let mut harness = Harness::start(&helper);
    harness.initialize();

    // The GET stream opens after `initialized`.
    server.wait_for(|requests| requests.iter().any(|r| r.method == "GET"));

    // A JSON response, with a string id kept as it was.
    harness.send(&json!({ "jsonrpc": "2.0", "id": "ping-a", "method": "ping" }));
    let reply = harness.next();
    assert_eq!(
        reply,
        json!({ "jsonrpc": "2.0", "id": "ping-a", "result": {} })
    );

    // An SSE response.
    harness.send(&json!({ "jsonrpc": "2.0", "id": 41, "method": "tools/list" }));
    assert_eq!(
        harness.next(),
        json!({ "jsonrpc": "2.0", "id": 41, "result": { "tools": [] } })
    );

    // A call that streams progress and asks the harness a question.
    harness.send(&json!({ "jsonrpc": "2.0", "id": 42, "method": "tools/call", "params": { "name": "ask", "arguments": {} } }));
    let progress = harness.next();
    assert_eq!(progress["method"], "notifications/progress");
    let question = harness.next();
    assert_eq!(question["method"], "elicitation/create");
    assert_eq!(question["id"], "elicit-1");
    harness.send(&json!({ "jsonrpc": "2.0", "id": "elicit-1", "result": { "action": "accept", "content": { "colour": "teal" } } }));
    let answer = harness.next();
    assert_eq!(answer["id"], 42);
    assert_eq!(answer["result"]["content"][0]["text"], "teal");

    // A notification from the harness.
    harness.send(&json!({ "jsonrpc": "2.0", "method": "notifications/roots/list_changed" }));
    server.wait_for(|requests| {
        requests
            .iter()
            .any(|r| r.rpc_method() == Some("notifications/roots/list_changed"))
    });

    // A subscription's update arrives on the GET stream.
    harness.send(&json!({ "jsonrpc": "2.0", "id": 43, "method": "resources/subscribe", "params": { "uri": "file:///synthetic" } }));
    let mut seen = [harness.next(), harness.next()];
    seen.sort_by_key(|message| message.get("id").is_some());
    assert_eq!(seen[0]["method"], "notifications/resources/updated");
    assert_eq!(seen[0]["params"]["uri"], "file:///synthetic");
    assert_eq!(seen[1], json!({ "jsonrpc": "2.0", "id": 43, "result": {} }));

    harness.close();
    let requests = server.wait_for(|requests| requests.iter().any(|r| r.method == "DELETE"));
    let initialize = &requests[0];
    assert_eq!(initialize.rpc_method(), Some("initialize"));
    assert_eq!(initialize.header("mcp-session-id"), None);
    assert_eq!(initialize.header("mcp-protocol-version"), None);
    assert_eq!(
        initialize.header("authorization"),
        Some("Bearer token-synthetic")
    );
    assert_eq!(initialize.header("x-static"), Some("static-synthetic"));
    for request in &requests[1..] {
        assert_eq!(
            request.header("mcp-session-id"),
            Some("session-synthetic-1"),
            "{request:?}"
        );
        assert_eq!(
            request.header("mcp-protocol-version"),
            Some("2025-11-25"),
            "{request:?}"
        );
    }
    let reply = requests
        .iter()
        .find(|r| r.body.as_ref().and_then(|b| b.get("id")) == Some(&json!("elicit-1")))
        .unwrap();
    assert_eq!(
        reply.body.as_ref().unwrap()["result"]["content"]["colour"],
        "teal"
    );
    let get = requests.iter().find(|r| r.method == "GET").unwrap();
    assert_eq!(get.header("accept"), Some("text/event-stream"));
}

#[test]
fn retries_a_rejected_bearer_once_it_changes() {
    let server = MockServer::start(Some("fresh-synthetic"));
    let helper = MockHelper::start(&server.url, "stale-synthetic", "fresh-synthetic");
    let mut harness = Harness::start(&helper);
    harness.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }));
    assert_eq!(
        harness.next(),
        json!({ "jsonrpc": "2.0", "id": 1, "result": {} })
    );
    assert_eq!(
        *helper.rejected.lock().unwrap(),
        vec![json!("stale-synthetic")]
    );
    let auth: Vec<_> = server
        .requests()
        .iter()
        .map(|r| r.header("authorization").unwrap().to_owned())
        .collect();
    assert_eq!(auth, ["Bearer stale-synthetic", "Bearer fresh-synthetic"]);
}

#[test]
fn does_not_retry_when_the_bearer_is_unchanged() {
    let server = MockServer::start(Some("fresh-synthetic"));
    let helper = MockHelper::start(&server.url, "stale-synthetic", "stale-synthetic");
    let mut harness = Harness::start(&helper);
    harness.send(&json!({ "jsonrpc": "2.0", "id": "x", "method": "ping" }));
    let reply = harness.next();
    assert_eq!(reply["id"], "x");
    assert_eq!(reply["error"]["code"], -32603);
    assert_eq!(
        *helper.rejected.lock().unwrap(),
        vec![json!("stale-synthetic")]
    );
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn stops_when_patterm_refuses_but_not_when_it_fails() {
    let server = MockServer::start(None);
    let helper = MockHelper::start(&server.url, "token-synthetic", "token-synthetic");
    let mut harness = Harness::start(&helper);
    let mut ping = |id: u64, failure: Option<Value>| {
        *helper.failure.lock().unwrap() = failure;
        harness.send(&json!({ "jsonrpc": "2.0", "id": id, "method": "ping" }));
        harness.next()
    };
    assert_eq!(ping(1, None)["result"], json!({}));
    let failed = json!({ "error": "Server Error", "refused": false });
    assert_eq!(ping(2, Some(failed))["result"], json!({}));
    let refused = json!({ "error": "Mock is not enabled for this agent", "refused": true });
    assert_eq!(
        ping(3, Some(refused))["error"]["message"],
        "Mock is not enabled for this agent"
    );
    // A later fault can't bring back a server already refused.
    let failed = json!({ "error": "Server Error", "refused": false });
    assert_eq!(ping(4, Some(failed))["error"]["message"], "Server Error");
    assert_eq!(server.requests().len(), 2);
    assert_eq!(ping(5, None)["result"], json!({}));
}

#[test]
fn answers_with_an_error_when_the_server_is_down() {
    // Not a port just closed, which another test's server may be given.
    let url = "http://127.0.0.1:1/mcp".to_owned();
    let helper = MockHelper::start(&url, "token-synthetic", "token-synthetic");
    let mut harness = Harness::start(&helper);
    harness.send(&json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/list" }));
    let reply = harness.next();
    assert_eq!(reply["id"], 9);
    assert_eq!(reply["error"]["code"], -32603);
    // A notification has no one to answer.
    harness.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    harness.send(&json!({ "jsonrpc": "2.0", "id": 10, "method": "ping" }));
    assert_eq!(harness.next()["id"], 10);
}

#[test]
fn resumes_the_get_stream_after_its_last_event() {
    let server = MockServer::start_with(None, true);
    let helper = MockHelper::start(&server.url, "token-synthetic", "token-synthetic");
    let mut harness = Harness::start(&helper);
    harness.initialize();
    // The TypeScript transport waits a second before reconnecting.
    let requests =
        server.wait_for(|requests| requests.iter().filter(|r| r.method == "GET").count() == 2);
    let gets: Vec<_> = requests.iter().filter(|r| r.method == "GET").collect();
    assert_eq!(gets[0].header("last-event-id"), None);
    assert_eq!(gets[1].header("last-event-id"), Some("prime-1"));
    assert_eq!(
        gets[1].header("mcp-session-id"),
        Some("session-synthetic-1")
    );
    harness.send(&json!({ "jsonrpc": "2.0", "id": 5, "method": "resources/subscribe", "params": { "uri": "file:///resumed" } }));
    let mut seen = [harness.next(), harness.next()];
    seen.sort_by_key(|message| message.get("id").is_some());
    assert_eq!(seen[0]["params"]["uri"], "file:///resumed");
}
