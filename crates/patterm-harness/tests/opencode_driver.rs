//! The OpenCode driver against a scripted fake daemon and `opencode` CLI.

#![expect(clippy::unwrap_used, reason = "a fake that misbehaves fails its test")]

mod support;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use patterm_harness::opencode::{
    Admission, BridgeToken, DaemonConfig, GoalAction, McpInstall, MemoryUpdate, OpenCodeDaemon,
    OpenCodeError, OpenCodeEvent, OpenCodeLaunch, OpenCodeSession, OpenCodeSetting, OpenCodeStatus,
    Prompt, PromptFile, PromptOutcome, QueueAction, QueueDelivery, SessionSpec, TaskStatus,
    TrackedPrompt, TrackedState, bridge_name,
};
use patterm_harness::{Delivery, Event, PermissionReply};
use serde_json::{Value, json};
use support::Scratch;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{self, UnboundedReceiver};

const SESSION: &str = "ses_root";
const CLI_VERSION: &str = "2.0.0";
const SOCKET: &str = "/run/patterm-fake/mcp.sock";
// Where the fake CLI finds the registration and leaves its record.
const DIRECTORY: &str = "FAKE_OPENCODE_DIRECTORY";

fn main() -> ExitCode {
    support::main(
        fake_cli,
        &[
            (
                "launch_installs_the_bridge_then_creates_the_session",
                || Box::pin(launch_installs_the_bridge_then_creates_the_session()),
            ),
            ("launch_stops_when_the_bridge_fails", || {
                Box::pin(launch_stops_when_the_bridge_fails())
            }),
            ("stale_server_is_replaced_only_while_idle", || {
                Box::pin(stale_server_is_replaced_only_while_idle())
            }),
            ("prompt_restores_dropped_tools_before_sending", || {
                Box::pin(prompt_restores_dropped_tools_before_sending())
            }),
            ("lost_prompt_reply_is_reconciled", || {
                Box::pin(lost_prompt_reply_is_reconciled())
            }),
            ("prompt_that_left_the_inbox_is_flagged", || {
                Box::pin(prompt_that_left_the_inbox_is_flagged())
            }),
            ("stream_is_shared_and_activity_settles", || {
                Box::pin(stream_is_shared_and_activity_settles())
            }),
            ("silent_or_dropped_stream_reconnects", || {
                Box::pin(silent_or_dropped_stream_reconnects())
            }),
            ("stale_registration_is_rediscovered", || {
                Box::pin(stale_registration_is_rediscovered())
            }),
            ("cli_stands_in_without_a_daemon", || {
                Box::pin(cli_stands_in_without_a_daemon())
            }),
            ("snapshot_nests_subagents_and_lists_tasks", || {
                Box::pin(snapshot_nests_subagents_and_lists_tasks())
            }),
            ("controls_follow_the_native_session", || {
                Box::pin(controls_follow_the_native_session())
            }),
            ("memory_changes_rebase_past_their_limit", || {
                Box::pin(memory_changes_rebase_past_their_limit())
            }),
            ("bridge_token_is_persistent_and_owner_only", || {
                Box::pin(bridge_token_is_persistent_and_owner_only())
            }),
        ],
    )
}

// `opencode --version`, `opencode api METHOD ROUTE` and
// `opencode service restart`.
fn fake_cli() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let directory = PathBuf::from(std::env::var(DIRECTORY).unwrap());
    match arguments.first().map(String::as_str) {
        Some("--version") => println!("opencode v{CLI_VERSION}"),
        // The new daemon registers under the CLI's version.
        Some("service") => {
            let mut registration = registration(&directory);
            registration["version"] = CLI_VERSION.into();
            std::fs::write(registration_path(&directory), registration.to_string()).unwrap();
            std::fs::write(directory.join("restarted"), "").unwrap();
        }
        _ => {
            let mut record =
                std::fs::read_to_string(directory.join("cli.jsonl")).unwrap_or_default();
            record.push_str(&format!("{}\n", json!(arguments)));
            std::fs::write(directory.join("cli.jsonl"), record).unwrap();
            if let Ok(failure) = std::fs::read_to_string(directory.join("cli-fails")) {
                eprintln!("{failure}");
                std::process::exit(1);
            }
            println!("{}", json!({ "data": {} }));
        }
    }
}

fn registration_path(directory: &Path) -> PathBuf {
    directory.join("state/opencode/service.json")
}

fn registration(directory: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(registration_path(directory)).unwrap()).unwrap()
}

#[derive(Clone)]
enum Reply {
    Json(u16, Value),
    /// Close the connection without answering, as a daemon that dies after
    /// taking the request does.
    HangUp,
}

#[derive(Default)]
struct Daemon {
    directory: PathBuf,
    password: String,
    /// `METHOD path` and body of every request, in order.
    calls: Vec<(String, Value)>,
    /// Scripted answers by `METHOD path`; anything else gets `{"data":{}}`.
    stubs: HashMap<String, Reply>,
    /// MCP servers by name with their status, for the one directory.
    mcp: Vec<(String, String)>,
    /// Servers whose connect fails.
    failing: HashSet<String>,
    streams: Vec<mpsc::UnboundedSender<String>>,
}

impl Daemon {
    fn answer(&mut self, method: &str, target: &str, body: Value) -> Reply {
        let path = target.split('?').next().unwrap_or_default();
        self.calls.push((format!("{method} {path}"), body));
        let ok = Reply::Json(200, json!({ "data": {} }));
        if path == "/api/info" {
            let version = registration(&self.directory)["version"].clone();
            return Reply::Json(
                200,
                json!({ "version": version, "pid": std::process::id() }),
            );
        }
        if let Some(name) = path.strip_prefix("/api/experimental/mcp/") {
            if let Some(name) = name.strip_suffix("/connect") {
                let failed = self.failing.contains(name);
                let status = if failed { "failed" } else { "connected" };
                self.mcp.retain(|(held, _)| held != name);
                self.mcp.push((name.to_owned(), status.to_owned()));
                if failed {
                    let refusal = json!({ "_tag": "McpError", "message": "Could not connect" });
                    return Reply::Json(500, refusal);
                }
            } else if !self.mcp.iter().any(|(held, _)| held == name) {
                self.mcp.push((name.to_owned(), "disabled".to_owned()));
            }
            return ok;
        }
        if path == "/api/mcp" {
            let listed: Vec<Value> = self
                .mcp
                .iter()
                .map(|(name, status)| json!({ "name": name, "status": { "status": status } }))
                .collect();
            return Reply::Json(200, json!({ "data": listed }));
        }
        self.stubs
            .get(&format!("{method} {path}"))
            .cloned()
            .unwrap_or(ok)
    }
}

async fn serve(listener: TcpListener, daemon: Arc<Mutex<Daemon>>) {
    while let Ok((socket, _)) = listener.accept().await {
        tokio::spawn(connection(socket, daemon.clone()));
    }
}

async fn connection(socket: TcpStream, daemon: Arc<Mutex<Daemon>>) {
    let mut socket = BufReader::new(socket);
    let mut line = String::new();
    socket.read_line(&mut line).await.unwrap();
    let mut request = line.split_whitespace().map(str::to_owned);
    let (Some(method), Some(target)) = (request.next(), request.next()) else {
        return;
    };
    let (mut length, mut authorisation) = (0, String::new());
    loop {
        line.clear();
        socket.read_line(&mut line).await.unwrap();
        let Some((name, value)) = line.trim().split_once(':') else {
            break;
        };
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap(),
            "authorization" => authorisation = value.trim().to_owned(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    socket.read_exact(&mut body).await.unwrap();
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (reply, mut events) = {
        let mut daemon = daemon.lock().unwrap();
        let credential = base64::engine::general_purpose::STANDARD
            .encode(format!("opencode:{}", daemon.password));
        if authorisation != format!("Basic {credential}") {
            (Reply::Json(401, Value::Null), None)
        } else if target == "/api/event" {
            let (stream, events) = mpsc::unbounded_channel();
            daemon.streams.push(stream);
            (Reply::HangUp, Some(events))
        } else {
            (daemon.answer(&method, &target, body), None)
        }
    };
    if let Some(events) = &mut events {
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        let _ = socket.write_all(head.as_bytes()).await;
        // Ends when the test closes the stream or the driver hangs up.
        loop {
            let frame = tokio::select! {
                frame = events.recv() => frame,
                _ = socket.read_u8() => None,
            };
            let Some(frame) = frame else {
                return;
            };
            let _ = socket.write_all(frame.as_bytes()).await;
        }
    } else if let Reply::Json(status, value) = reply {
        let value = value.to_string();
        let response = format!(
            "HTTP/1.1 {status} Fake\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{value}",
            value.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
    }
}

struct Fake {
    scratch: Scratch,
    daemon: Arc<Mutex<Daemon>>,
    port: u16,
}

impl Fake {
    async fn start(name: &str) -> Self {
        let scratch = Scratch::new(name);
        std::fs::create_dir_all(scratch.0.join("state/opencode")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let daemon = Arc::new(Mutex::new(Daemon {
            directory: scratch.0.clone(),
            ..Daemon::default()
        }));
        tokio::spawn(serve(listener, daemon.clone()));
        let fake = Self {
            scratch,
            daemon,
            port,
        };
        fake.register("first", CLI_VERSION);
        fake
    }

    // Starts the daemon over, in effect: a new credential and registration.
    fn register(&self, password: &str, version: &str) {
        self.daemon.lock().unwrap().password = password.to_owned();
        let registration = json!({
            "url": format!("http://127.0.0.1:{}", self.port),
            "password": password,
            "pid": std::process::id(),
            "version": version,
        });
        std::fs::write(registration_path(&self.scratch.0), registration.to_string()).unwrap();
    }

    fn config(&self) -> DaemonConfig {
        let directory = self.scratch.0.clone();
        let mut config = DaemonConfig::new(
            directory.join("state"),
            directory.clone(),
            vec![
                (support::FAKE.into(), "opencode".into()),
                (DIRECTORY.into(), directory.display().to_string()),
            ],
            BridgeToken::persistent(&directory).unwrap(),
            Box::new(|| McpInstall {
                shim: vec!["patterm-mcp".into()],
                socket: SOCKET.into(),
                servers: vec![(
                    "docs".into(),
                    json!({ "type": "remote", "url": "https://docs.invalid/mcp", "disabled": false }),
                )],
            }),
        );
        config.settle = Duration::from_millis(30);
        config
    }

    fn client(&self) -> OpenCodeDaemon {
        OpenCodeDaemon::new(self.config())
    }

    fn spec(&self, session_id: &str) -> SessionSpec {
        SessionSpec {
            executable: support::executable(),
            cwd: self.scratch.0.clone(),
            session_id: session_id.into(),
            model: None,
            reasoning: None,
            tracked: Vec::new(),
        }
    }

    fn launch(&self, resume_id: Option<&str>) -> OpenCodeLaunch {
        OpenCodeLaunch {
            executable: support::executable(),
            cwd: self.scratch.0.clone(),
            resume_id: resume_id.map(str::to_owned),
            name: None,
            context: "Be brief.".into(),
            model: Some("anthropic/claude".into()),
            reasoning: Some("high".into()),
            reconnect_mcp: false,
        }
    }

    fn stub(&self, route: &str, reply: Value) {
        self.reply(route, Reply::Json(200, reply));
    }

    fn reply(&self, route: &str, reply: Reply) {
        self.daemon
            .lock()
            .unwrap()
            .stubs
            .insert(route.into(), reply);
    }

    // The bridge and the user's server, connected as after a launch.
    fn tools_connected(&self) {
        self.daemon.lock().unwrap().mcp = vec![
            (bridge_name(SOCKET), "connected".into()),
            ("docs".into(), "connected".into()),
        ];
    }

    fn emit(&self, kind: &str, data: Value) {
        let frame = format!("data: {}\n\n", json!({ "type": kind, "data": data }));
        self.daemon
            .lock()
            .unwrap()
            .streams
            .retain(|stream| stream.send(frame.clone()).is_ok());
    }

    /// Every request so far as `METHOD path`.
    fn log(&self) -> Vec<String> {
        let daemon = self.daemon.lock().unwrap();
        daemon
            .calls
            .iter()
            .map(|(route, _)| route.clone())
            .collect()
    }

    /// The bodies sent to one route.
    fn sent(&self, route: &str) -> Vec<Value> {
        let daemon = self.daemon.lock().unwrap();
        let sent = daemon.calls.iter().filter(|(called, _)| called == route);
        sent.map(|(_, body)| body.clone()).collect()
    }

    fn cli_calls(&self) -> Vec<Value> {
        std::fs::read_to_string(self.scratch.0.join("cli.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

type Events = UnboundedReceiver<Event<OpenCodeEvent>>;

async fn next(events: &mut Events, matches: impl Fn(&OpenCodeEvent) -> bool) -> OpenCodeEvent {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("event in time")
            .expect("driver open")
            .event;
        if matches(&event) {
            return event;
        }
    }
}

fn status(wanted: OpenCodeStatus) -> impl Fn(&OpenCodeEvent) -> bool {
    move |event| matches!(event, OpenCodeEvent::Status(status) if *status == wanted)
}

fn text(text: &str, message_id: &str) -> Prompt {
    Prompt {
        text: text.into(),
        files: Vec::new(),
        message_id: Some(message_id.into()),
        relayed: false,
        guard: None,
    }
}

fn states(session: &OpenCodeSession) -> Vec<(String, TrackedState)> {
    let tracked = session.tracked().into_iter();
    tracked
        .map(|prompt| (prompt.message_id, prompt.state))
        .collect()
}

fn not_found(id: &str) -> Reply {
    let message = format!("Message not found: {id}");
    Reply::Json(404, json!({ "_tag": "NotFoundError", "message": message }))
}

async fn launch_installs_the_bridge_then_creates_the_session() {
    let fake = Fake::start("opencode-launch").await;
    let client = fake.client();
    fake.stub("POST /api/session", json!({ "data": { "id": "ses_new" } }));
    assert_eq!(client.launch(&fake.launch(None)).await.unwrap(), "ses_new");

    let bridge = format!("/api/experimental/mcp/{}", bridge_name(SOCKET));
    let log = fake.log();
    let at = |route: &str| {
        let found = log.iter().position(|called| called == route);
        found.unwrap_or_else(|| panic!("{route} in {log:?}"))
    };
    // Session writes stay behind the installation.
    assert!(at(&format!("PUT {bridge}")) < at(&format!("POST {bridge}/connect")));
    assert!(at(&format!("POST {bridge}/connect")) < at("POST /api/session"));
    assert!(at("POST /api/experimental/mcp/docs/connect") < at("POST /api/session"));
    let context = "PUT /api/experimental/session/ses_new/instructions/entries/patterm";
    assert!(at("POST /api/session") < at(context));
    assert_eq!(fake.sent(context), [json!({ "value": "Be brief." })]);

    // Servers are staged disabled and carry the bridge token, not an agent.
    let token = BridgeToken::persistent(&fake.scratch.0).unwrap();
    let staged = &fake.sent(&format!("PUT {bridge}"))[0]["config"];
    assert_eq!(staged["command"], json!(["patterm-mcp"]));
    assert_eq!(
        (&staged["disabled"], &staged["codemode"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(staged["environment"]["PATTERM_MCP_SOCKET"], SOCKET);
    assert_eq!(
        staged["environment"]["PATTERM_OPENCODE_BRIDGE"],
        token.as_str()
    );
    let server = &fake.sent("PUT /api/experimental/mcp/docs")[0]["config"];
    assert_eq!(
        (&server["type"], &server["disabled"]),
        (&json!("remote"), &json!(true))
    );
    let created = &fake.sent("POST /api/session")[0];
    assert_eq!(
        created["location"]["directory"],
        fake.scratch.0.display().to_string()
    );
    assert_eq!(
        created["model"],
        json!({ "providerID": "anthropic", "id": "claude", "variant": "high" })
    );
    assert_eq!(created.get("title"), None);

    // A later launch in the directory reuses the installation.
    client.launch(&fake.launch(None)).await.unwrap();
    assert_eq!(fake.sent("PUT /api/experimental/mcp/docs").len(), 1);
    assert_eq!(
        fake.sent("POST /api/experimental/mcp/docs/connect").len(),
        1
    );

    // A session that lives elsewhere is not resumed here, nor written to.
    let elsewhere = json!({ "data": { "location": { "directory": "/elsewhere" } } });
    fake.stub("GET /api/session/ses_else", elsewhere);
    let error = client
        .launch(&fake.launch(Some("ses_else")))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("does not match"), "{error}");
    assert!(!fake.log().iter().any(|called| called.contains("ses_else/")));

    let (_attached, _events) = client.session(fake.spec("ses_new"));
    let error = client
        .launch(&fake.launch(Some("ses_new")))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("already attached"), "{error}");
}

async fn launch_stops_when_the_bridge_fails() {
    let fake = Fake::start("opencode-bridge").await;
    fake.daemon
        .lock()
        .unwrap()
        .failing
        .insert(bridge_name(SOCKET));
    let error = fake.client().launch(&fake.launch(None)).await.unwrap_err();
    assert_eq!(error.to_string(), "Could not connect");
    assert!(!fake.log().contains(&"POST /api/session".to_owned()));
}

async fn stale_server_is_replaced_only_while_idle() {
    let fake = Fake::start("opencode-version").await;
    fake.register("first", "1.9.0");
    let client = fake.client();
    let restarted = fake.scratch.0.join("restarted");

    // A restart would interrupt the turn another client is running.
    fake.stub(
        "GET /api/session/active",
        json!({ "data": { "ses_other": { "type": "running" } } }),
    );
    let error = client.launch(&fake.launch(None)).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "OpenCode server version mismatch: CLI 2.0.0, server 1.9.0, with 1 OpenCode turn running."
    );
    assert!(matches!(
        error,
        OpenCodeError::VersionMismatch {
            running: Some(1),
            ..
        }
    ));
    assert!(!restarted.exists());
    assert!(!fake.log().iter().any(|called| called.contains("/mcp")));

    fake.stub("GET /api/session/active", json!({ "data": {} }));
    fake.stub("POST /api/session", json!({ "data": { "id": "ses_new" } }));
    assert_eq!(client.launch(&fake.launch(None)).await.unwrap(), "ses_new");
    assert!(restarted.exists());
}

async fn prompt_restores_dropped_tools_before_sending() {
    let fake = Fake::start("opencode-prompt").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    let route = "POST /api/session/ses_root/prompt";
    fake.stub(route, json!({ "data": { "id": "msg_m1" } }));
    fake.tools_connected();

    let files = vec![
        PromptFile::Reference {
            path: "/work/a b.txt".into(),
            name: "a b.txt".into(),
            directory: false,
        },
        PromptFile::Reference {
            path: "/work/src".into(),
            name: "src".into(),
            directory: true,
        },
    ];
    let prompt = Prompt {
        files,
        ..text(" hello ", "m1")
    };
    assert_eq!(
        session.prompt(prompt).await.unwrap(),
        PromptOutcome::Admitted("msg_m1".into())
    );
    let sent = &fake.sent(route)[0];
    assert_eq!(sent["text"], "hello");
    assert_eq!(
        (&sent["delivery"], &sent["resume"]),
        (&json!("steer"), &json!(true))
    );
    assert_eq!(sent["id"], "msg_m1");
    assert_eq!(
        sent["files"][0],
        json!({ "uri": "file:///work/a%20b.txt", "name": "a b.txt" })
    );
    assert_eq!(sent["files"][1]["uri"], "file:///work/src/");
    assert_eq!(
        states(&session),
        [("msg_m1".to_owned(), TrackedState::Pending)]
    );
    // Connected tools are left alone.
    assert!(
        !fake
            .log()
            .iter()
            .any(|called| called.starts_with("PUT /api/experimental/mcp"))
    );

    // The guard has the last word on what goes out, if anything.
    let edited = Prompt {
        guard: Some(Box::new(|| Admission::Send("edited".into()))),
        ..text("draft", "m2")
    };
    session.prompt(edited).await.unwrap();
    assert_eq!(fake.sent(route)[1]["text"], "edited");
    let withdrawn = Prompt {
        guard: Some(Box::new(|| Admission::Dropped)),
        ..text("draft", "m3")
    };
    assert_eq!(
        session.prompt(withdrawn).await.unwrap(),
        PromptOutcome::Dropped
    );
    assert_eq!(fake.sent(route).len(), 2);

    // OpenCode dropped the idle directory's services: they are put back.
    fake.daemon.lock().unwrap().mcp.clear();
    session.prompt(text("again", "m4")).await.unwrap();
    assert_eq!(fake.sent("PUT /api/experimental/mcp/docs").len(), 1);
    assert_eq!(fake.sent(route).len(), 3);

    // When they cannot be, the prompt fails before it is sent.
    {
        let mut daemon = fake.daemon.lock().unwrap();
        daemon.mcp.clear();
        daemon.failing.insert("docs".into());
    }
    let error = session.prompt(text("lost", "m5")).await.unwrap_err();
    assert!(
        matches!(
            error,
            OpenCodeError::Command {
                definitive: true,
                ..
            }
        ),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(
        message.starts_with("OpenCode dropped Patterm's MCP tools"),
        "{message}"
    );
    assert!(message.contains("docs did not reconnect"), "{message}");
    assert_eq!(fake.sent(route).len(), 3);
}

async fn lost_prompt_reply_is_reconciled() {
    let fake = Fake::start("opencode-lost").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    fake.tools_connected();
    let route = "POST /api/session/ses_root/prompt";
    let inbox = "GET /api/session/ses_root/inbox";

    // The daemon took the prompt and died before answering: the inbox shows
    // it was admitted.
    fake.reply(route, Reply::HangUp);
    fake.stub(
        inbox,
        json!({ "data": [{ "id": "msg_m1", "type": "user" }] }),
    );
    let outcome = session.prompt(text("hello", "m1")).await.unwrap();
    assert_eq!(outcome, PromptOutcome::Admitted("msg_m1".into()));
    assert_eq!(
        states(&session),
        [("msg_m1".to_owned(), TrackedState::Pending)]
    );

    // Found nowhere, it may still be running, so it stays uncertain.
    fake.stub(inbox, json!({ "data": [] }));
    fake.reply(
        "GET /api/session/ses_root/message/msg_m2",
        not_found("msg_m2"),
    );
    let error = session.prompt(text("hello", "m2")).await.unwrap_err();
    assert!(
        matches!(error, OpenCodeError::UncertainDelivery(_)),
        "{error:?}"
    );
    assert_eq!(
        states(&session)[1],
        ("msg_m2".to_owned(), TrackedState::Uncertain)
    );
    assert_eq!(session.reconcile("m2").await, Delivery::Unknown);
    // Once the inbox shows it, it was accepted and is tracked as waiting.
    fake.stub(
        inbox,
        json!({ "data": [{ "id": "msg_m2", "type": "user" }] }),
    );
    assert_eq!(session.reconcile("m2").await, Delivery::Accepted);
    assert_eq!(states(&session)[1].1, TrackedState::Pending);

    // A 4xx answer is OpenCode refusing it.
    let refusal = json!({ "_tag": "ModelError", "message": "No model is configured" });
    fake.reply(route, Reply::Json(400, refusal));
    let error = session.prompt(text("hello", "m3")).await.unwrap_err();
    assert_eq!(error.to_string(), "No model is configured");
    assert!(matches!(
        error,
        OpenCodeError::Command {
            status: Some(400),
            ..
        }
    ));
    assert_eq!(states(&session).len(), 2);
}

async fn prompt_that_left_the_inbox_is_flagged() {
    let fake = Fake::start("opencode-dropped").await;
    let client = fake.client();
    let tracked = |message_id: &str| TrackedPrompt {
        message_id: message_id.into(),
        text: "steer this".into(),
        files: 1,
        state: TrackedState::Pending,
        created_at: SystemTime::now(),
    };
    let spec = SessionSpec {
        tracked: vec![
            tracked("msg_shown"),
            tracked("msg_waiting"),
            tracked("msg_gone"),
        ],
        ..fake.spec(SESSION)
    };
    let (session, mut events) = client.session(spec);
    fake.stub(
        "GET /api/session/ses_root/message",
        json!({ "data": [{ "id": "msg_shown", "type": "user" }] }),
    );
    fake.stub("GET /api/session/ses_root/inbox", json!({ "data": [{ "id": "msg_waiting", "type": "user", "payload": { "text": "steer this" }, "delivery": "steer" }] }));
    fake.reply(
        "GET /api/session/ses_root/message/msg_gone",
        not_found("msg_gone"),
    );

    let snapshot = session.snapshot().await.unwrap();
    let queue: Vec<_> = snapshot
        .queue
        .iter()
        .map(|queued| (queued.id.as_str(), queued.delivery))
        .collect();
    assert_eq!(
        queue,
        [
            ("msg_waiting", QueueDelivery::Steer),
            ("msg_gone", QueueDelivery::Undelivered)
        ]
    );
    assert_eq!(
        (snapshot.queue[1].text.as_str(), snapshot.queue[1].files),
        ("steer this", 1)
    );
    assert_eq!(
        states(&session),
        [
            ("msg_waiting".to_owned(), TrackedState::Pending),
            ("msg_gone".to_owned(), TrackedState::Dropped)
        ]
    );
    next(&mut events, |event| matches!(event, OpenCodeEvent::Tracked)).await;

    // It is no longer in the inbox: steering cannot work, cancelling only
    // dismisses it.
    let error = session
        .update_queued("msg_gone", QueueAction::Steer)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("never reached the agent"),
        "{error}"
    );
    session
        .update_queued("msg_gone", QueueAction::Cancel)
        .await
        .unwrap();
    assert!(
        !fake
            .log()
            .iter()
            .any(|called| called.contains("inbox/msg_gone"))
    );
    // A waiting one is cancelled natively.
    session
        .update_queued("msg_waiting", QueueAction::Cancel)
        .await
        .unwrap();
    assert!(
        fake.log()
            .contains(&"DELETE /api/session/ses_root/inbox/msg_waiting".to_owned())
    );
    assert_eq!(states(&session), []);
}

async fn stream_is_shared_and_activity_settles() {
    let fake = Fake::start("opencode-stream").await;
    let client = fake.client();
    let (first, mut events) = client.session(fake.spec("ses_a"));
    let (second, mut others) = client.session(fake.spec("ses_b"));
    first.subscribe().await.unwrap();
    second.subscribe().await.unwrap();
    next(&mut events, |event| matches!(event, OpenCodeEvent::Stale)).await;
    next(&mut others, |event| matches!(event, OpenCodeEvent::Stale)).await;
    assert_eq!(fake.daemon.lock().unwrap().streams.len(), 1);

    let about = json!({ "sessionID": "ses_a" });
    fake.emit("session.execution.started", about.clone());
    next(&mut events, status(OpenCodeStatus::Working)).await;
    fake.emit(
        "session.text.delta",
        json!({ "sessionID": "ses_a", "assistantMessageID": "msg_1", "delta": "hi" }),
    );
    let delta = next(&mut events, |event| {
        matches!(event, OpenCodeEvent::Native(_))
    })
    .await;
    let OpenCodeEvent::Native(delta) = delta else {
        unreachable!()
    };
    assert_eq!(
        (delta.kind.as_str(), &delta.data["delta"]),
        ("session.text.delta", &json!("hi"))
    );

    // An end followed at once by a successor is a turn boundary, never idle.
    fake.emit("session.execution.succeeded", about.clone());
    fake.emit("session.execution.started", about.clone());
    let mut seen = Vec::new();
    while !matches!(seen.last(), Some(OpenCodeEvent::TurnBoundary)) {
        seen.push(next(&mut events, |_| true).await);
    }
    assert!(!seen.iter().any(status(OpenCodeStatus::Idle)), "{seen:?}");
    fake.emit("session.execution.succeeded", about);
    next(&mut events, status(OpenCodeStatus::Idle)).await;

    // A subagent's request pauses its parent, found by asking the daemon
    // whose child it is, and the reply goes to the subagent.
    fake.stub(
        "GET /api/session/ses_child",
        json!({ "data": { "id": "ses_child", "parentID": "ses_a" } }),
    );
    let request = json!({ "id": "per_1", "sessionID": "ses_child", "action": "edit" });
    fake.stub(
        "GET /api/permission/request",
        json!({ "data": [request.clone()] }),
    );
    fake.emit("permission.asked", request);
    next(&mut events, status(OpenCodeStatus::Permission)).await;
    let snapshot = first.snapshot().await.unwrap();
    assert_eq!(snapshot.status, Some(OpenCodeStatus::Permission));
    let asked = &snapshot.permissions[0];
    assert_eq!(
        (asked.id.as_str(), asked.session_id.as_str(), asked.subagent),
        ("per_1", "ses_child", true)
    );
    first
        .answer_permission("per_1", PermissionReply::Reject(Some("no".into())))
        .await
        .unwrap();
    assert_eq!(
        fake.sent("POST /api/session/ses_child/permission/per_1/reply"),
        [json!({ "decision": "reject", "message": "no" })]
    );
    fake.emit(
        "permission.replied",
        json!({ "sessionID": "ses_child", "requestID": "per_1" }),
    );
    next(&mut events, status(OpenCodeStatus::Idle)).await;

    // None of it was the other session's business.
    assert!(others.try_recv().is_err());
    let error = second
        .answer_permission("per_1", PermissionReply::Once)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("does not belong"), "{error}");
}

async fn silent_or_dropped_stream_reconnects() {
    let fake = Fake::start("opencode-reconnect").await;
    let mut config = fake.config();
    config.stream_idle = Duration::from_millis(200);
    let client = OpenCodeDaemon::new(config);
    let (session, mut events) = client.session(fake.spec(SESSION));
    session.subscribe().await.unwrap();
    next(&mut events, |event| matches!(event, OpenCodeEvent::Stale)).await;
    let before = session.snapshot().await.unwrap().controls_revision;

    // No heartbeat for longer than the idle limit: the connection is dead.
    next(&mut events, |event| {
        matches!(event, OpenCodeEvent::Reconnecting)
    })
    .await;
    next(&mut events, |event| matches!(event, OpenCodeEvent::Stale)).await;
    // The daemon behind the new stream may be another, so controls refresh.
    assert_ne!(session.snapshot().await.unwrap().controls_revision, before);

    fake.daemon.lock().unwrap().streams.clear();
    next(&mut events, |event| {
        matches!(event, OpenCodeEvent::Reconnecting)
    })
    .await;
    next(&mut events, |event| matches!(event, OpenCodeEvent::Stale)).await;
    fake.emit("session.execution.started", json!({ "sessionID": SESSION }));
    next(&mut events, status(OpenCodeStatus::Working)).await;

    // The last subscriber leaving closes the connection.
    session.unsubscribe();
    tokio::time::sleep(Duration::from_millis(100)).await;
    fake.emit(
        "session.execution.succeeded",
        json!({ "sessionID": SESSION }),
    );
    assert!(fake.daemon.lock().unwrap().streams.is_empty());
}

async fn stale_registration_is_rediscovered() {
    let fake = Fake::start("opencode-stale").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    fake.stub(
        "GET /api/session/ses_root",
        json!({ "data": { "title": " Fix the build " } }),
    );
    assert_eq!(
        session.title().await.unwrap().as_deref(),
        Some("Fix the build")
    );

    // The daemon restarted under a new credential: the old one is refused
    // before the request runs, so it is read again and the request retried.
    fake.register("second", CLI_VERSION);
    assert_eq!(
        session.title().await.unwrap().as_deref(),
        Some("Fix the build")
    );
    assert!(fake.cli_calls().is_empty());

    // A registration that names some other process is not trusted, so
    // only the CLI is left to ask.
    fake.register("third", CLI_VERSION);
    let mut registration = registration(&fake.scratch.0);
    registration["pid"] = json!(1);
    std::fs::write(registration_path(&fake.scratch.0), registration.to_string()).unwrap();
    assert_eq!(session.title().await.unwrap(), None);
    assert_eq!(
        fake.cli_calls(),
        [json!(["api", "GET", "/api/session/ses_root"])]
    );
}

async fn cli_stands_in_without_a_daemon() {
    let fake = Fake::start("opencode-cli").await;
    std::fs::remove_file(registration_path(&fake.scratch.0)).unwrap();
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));

    session.interrupt(true).await.unwrap();
    assert_eq!(
        fake.cli_calls(),
        [json!([
            "api",
            "POST",
            "/api/session/ses_root/interrupt?resume=true"
        ])]
    );
    assert!(fake.log().is_empty());

    // A body would be readable in the process list, so one is never handed
    // to the CLI: the request fails without having run.
    let memory = MemoryUpdate {
        changes: "private".into(),
        full: true,
        snapshot: Box::new(String::new),
    };
    let error = session.update_memory(memory).await.unwrap_err();
    assert!(
        matches!(
            error,
            OpenCodeError::Command {
                definitive: true,
                ..
            }
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("was not found"), "{error}");
    assert_eq!(fake.cli_calls().len(), 1);

    // A failure shows OpenCode's own message and status, never the output:
    // it can echo the request.
    let failure = "{\"_tag\":\"NotFoundError\",\"message\":\"Session not found\"}\nHTTP 404 for --data secret";
    std::fs::write(fake.scratch.0.join("cli-fails"), failure).unwrap();
    let error = session.interrupt(false).await.unwrap_err();
    assert_eq!(error.to_string(), "Session not found");
    assert!(matches!(
        error,
        OpenCodeError::Command {
            status: Some(404),
            definitive: false,
            ..
        }
    ));
    assert!(!format!("{error:?}").contains("secret"));
}

async fn snapshot_nests_subagents_and_lists_tasks() {
    let fake = Fake::start("opencode-snapshot").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    let tool = json!({
        "type": "tool", "id": "call_1", "name": "task",
        "state": {
            "status": "running",
            "input": { "description": "Explore the repo", "agent": "explore" },
            "metadata": { "sessionID": "ses_child" },
        },
    });
    let reply = json!({
        "id": "msg_2", "type": "assistant", "content": [{ "type": "text", "text": "On it" }, tool],
        "tokens": { "input": 100, "cache": { "read": 20, "write": 5 } },
        "model": { "providerID": "anthropic", "id": "claude" },
        "time": { "created": 1_700_000_000_000_u64 },
    });
    // Newest first, as the daemon lists them.
    fake.stub("GET /api/session/ses_root/message", json!({ "data": [reply, { "id": "msg_1", "type": "user" }], "cursor": { "next": "older" } }));
    fake.stub("GET /api/session/ses_child/message", json!({ "data": [{ "id": "msg_c2", "type": "assistant" }, { "id": "msg_c1", "type": "user" }] }));
    fake.stub("GET /api/session/active", json!({ "data": { "ses_root": { "type": "running" }, "ses_child": { "type": "running" } } }));
    fake.stub("GET /api/session/ses_root", json!({ "data": { "tokens": { "input": 1000, "output": 50, "reasoning": 5, "cache": { "read": 10, "write": 0 } }, "cost": 0.5 } }));
    fake.stub("GET /api/model", json!({ "data": [{ "providerID": "anthropic", "id": "claude", "limit": { "context": 200_000 } }] }));
    fake.stub(
        "GET /api/session/ses_root/form",
        json!({ "data": [{ "id": "frm_1", "sessionID": "ses_root" }] }),
    );

    let snapshot = session.snapshot().await.unwrap();
    let ids = |rows: &[Value]| rows.iter().map(|row| row["id"].clone()).collect::<Vec<_>>();
    assert_eq!(ids(&snapshot.rows), ["msg_1", "msg_2"]);
    assert_eq!(
        (snapshot.truncated, snapshot.cursor.as_deref()),
        (false, Some("older"))
    );
    // A form with no permission beside it is a question, and wins over work.
    assert_eq!(snapshot.status, Some(OpenCodeStatus::Question));
    let nested = &snapshot.subagents[0];
    assert_eq!(
        (
            nested.subagent.session_id.as_str(),
            nested.subagent.message_id.as_str(),
            nested.subagent.tool_call_id.as_str()
        ),
        ("ses_child", "msg_2", "call_1")
    );
    assert_eq!(ids(&nested.rows), ["msg_c1", "msg_c2"]);
    let task = &snapshot.tasks[0];
    assert_eq!(
        (task.id.as_str(), task.label.as_str(), task.kind.as_str()),
        ("ses_child", "Explore the repo", "explore")
    );
    assert_eq!((task.status, task.stoppable), (TaskStatus::Running, true));
    let usage = &snapshot.usage;
    assert_eq!(
        (usage.context_tokens, usage.context_window),
        (Some(125), Some(200_000))
    );
    assert_eq!(
        (usage.input_tokens, usage.output_tokens, usage.cost_usd),
        (Some(1010), Some(55), Some(0.5))
    );
    assert!(usage.last_model_activity_at.is_some());

    // A subagent is stopped on its own session, and only this session's.
    session.stop_task("ses_child").await.unwrap();
    assert!(
        fake.log()
            .contains(&"POST /api/session/ses_child/interrupt".to_owned())
    );
    assert!(session.stop_task("ses_other").await.is_err());
}

async fn controls_follow_the_native_session() {
    let fake = Fake::start("opencode-controls").await;
    let client = fake.client();
    let spec = SessionSpec {
        model: Some("openai/gpt".into()),
        reasoning: Some("low".into()),
        ..fake.spec(SESSION)
    };
    let (session, _events) = client.session(spec);
    let models = json!({ "data": [
        { "providerID": "anthropic", "id": "claude", "name": "Claude", "variants": [{ "id": "high" }, { "id": "max", "name": "Maximum" }] },
        { "providerID": "openai", "id": "gpt" },
        { "providerID": "openai", "id": "old", "enabled": false },
    ] });
    fake.stub("GET /api/model", models);
    fake.stub(
        "GET /api/provider",
        json!({ "data": [{ "id": "anthropic", "name": "Anthropic" }] }),
    );
    fake.stub("GET /api/agent", json!({ "data": [{ "id": "build", "name": "Build" }, { "id": "explore", "mode": "subagent" }] }));
    fake.stub("GET /api/command", json!({ "data": [{ "name": "goal" }, { "name": "review", "description": "Review changes" }] }));

    // Until the native session reports a model, the launch's stands.
    let controls = session.controls().await.unwrap();
    assert_eq!(
        (controls.model.as_str(), controls.variant.as_str()),
        ("openai/gpt", "low")
    );
    let listed: Vec<_> = controls
        .models
        .iter()
        .map(|model| {
            (
                model.value.as_str(),
                model.label.as_str(),
                model.provider.as_str(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("anthropic/claude", "Claude", "Anthropic"),
            ("openai/gpt", "openai/gpt", "openai")
        ]
    );
    assert_eq!(controls.agent.as_deref(), Some("build"));
    assert_eq!(controls.agents.len(), 1);
    assert!(controls.goals);
    let commands: Vec<_> = controls
        .commands
        .iter()
        .map(|command| command.name.as_str())
        .collect();
    assert_eq!(
        commands,
        [
            "compact", "undo", "redo", "rename", "shell", "goal", "review"
        ]
    );

    // The native session is authoritative once it does.
    fake.stub("GET /api/session/ses_root", json!({ "data": { "model": { "providerID": "anthropic", "id": "claude", "variant": "high" } } }));
    let live = session.controls().await.unwrap();
    assert_eq!(
        (live.model.as_str(), live.variant.as_str()),
        ("anthropic/claude", "high")
    );
    let variants: Vec<_> = live
        .variants
        .iter()
        .map(|variant| (variant.value.as_str(), variant.label.as_str()))
        .collect();
    assert_eq!(variants, [("high", "High"), ("max", "Maximum")]);
    assert_ne!(live.revision, controls.revision);

    session
        .configure(OpenCodeSetting::Variant("max".into()))
        .await
        .unwrap();
    session
        .configure(OpenCodeSetting::Variant("default".into()))
        .await
        .unwrap();
    assert_eq!(
        fake.sent("POST /api/session/ses_root/model"),
        [
            json!({ "model": { "providerID": "anthropic", "id": "claude", "variant": "max" } }),
            json!({ "model": { "providerID": "anthropic", "id": "claude" } }),
        ]
    );
    assert!(
        session
            .configure(OpenCodeSetting::Variant("silly".into()))
            .await
            .is_err()
    );
    assert!(
        session
            .configure(OpenCodeSetting::Model("claude".into()))
            .await
            .is_err()
    );

    // Built-ins are session calls; anything else is the daemon's command.
    session.command("rename", " Build fix ").await.unwrap();
    assert_eq!(
        fake.sent("PATCH /api/session/ses_root"),
        [json!({ "title": "Build fix" })]
    );
    fake.stub(
        "GET /api/session/active",
        json!({ "data": { "ses_root": { "type": "running" } } }),
    );
    let error = session.command("undo", "").await.unwrap_err();
    assert!(
        error.to_string().contains("Stop the running turn"),
        "{error}"
    );
    fake.tools_connected();
    session
        .goal(GoalAction::Set("ship it".into()))
        .await
        .unwrap();
    session.goal(GoalAction::Pause).await.unwrap();
    assert_eq!(
        fake.sent("POST /api/session/ses_root/command"),
        [
            json!({ "name": "goal", "text": "ship it", "delivery": "queue" }),
            json!({ "name": "goal", "text": "pause", "delivery": "queue" }),
        ]
    );
    // As for prompts, a 4xx answer cannot have run.
    let refusal = json!({ "_tag": "BusyError", "message": "Nothing to compact" });
    fake.reply(
        "POST /api/session/ses_root/compact",
        Reply::Json(409, refusal),
    );
    let error = session.compact().await.unwrap_err();
    assert!(matches!(
        error,
        OpenCodeError::Command {
            definitive: true,
            status: Some(409),
            ..
        }
    ));
}

async fn memory_changes_rebase_past_their_limit() {
    let fake = Fake::start("opencode-memory").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    let update = |changes: &str| MemoryUpdate {
        changes: changes.into(),
        full: false,
        snapshot: Box::new(|| "everything".into()),
    };
    let entries = "/api/experimental/session/ses_root/instructions/entries";
    let changes = format!("PUT {entries}/patterm-memory-changes");

    session.update_memory(update("first")).await.unwrap();
    session.update_memory(update("second")).await.unwrap();
    session.update_memory(update("")).await.unwrap();
    assert_eq!(
        fake.sent(&changes),
        [
            json!({ "value": "first" }),
            json!({ "value": "first\n\nsecond" })
        ]
    );

    // Past the limit the whole memory replaces the baseline and the changes
    // start over.
    session
        .update_memory(update(&"x".repeat(2048)))
        .await
        .unwrap();
    assert_eq!(
        fake.sent(&format!("PUT {entries}/patterm-memory")),
        [json!({ "value": "everything" })]
    );
    assert_eq!(
        fake.sent(&format!("DELETE {entries}/patterm-memory-changes"))
            .len(),
        1
    );
    session.update_memory(update("third")).await.unwrap();
    assert_eq!(fake.sent(&changes)[2], json!({ "value": "third" }));
}

async fn bridge_token_is_persistent_and_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("opencode-token");
    let path = scratch.0.join("opencode-bridge-token");
    let token = BridgeToken::persistent(&scratch.0).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // Bridge clients the daemon already runs keep working after a restart.
    assert!(
        BridgeToken::persistent(&scratch.0)
            .unwrap()
            .matches(token.as_str())
    );
    assert!(!token.matches("another"));

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let error = BridgeToken::persistent(&scratch.0).err().unwrap();
    assert_eq!(
        error.to_string(),
        "OpenCode bridge token must be an owner-only file"
    );

    std::fs::remove_file(&path).unwrap();
    std::fs::write(scratch.0.join("elsewhere"), token.as_str()).unwrap();
    std::os::unix::fs::symlink(scratch.0.join("elsewhere"), &path).unwrap();
    assert!(matches!(
        BridgeToken::persistent(&scratch.0),
        Err(OpenCodeError::Token(_))
    ));
}
