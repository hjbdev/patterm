//! A scripted OpenCode daemon, over HTTP and SSE, and the `opencode` CLI.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use patterm_harness::opencode::{
    BridgeToken, DaemonConfig, McpInstall, OpenCodeDaemon, OpenCodeLaunch, SessionSpec, bridge_name,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::support::{self, Scratch};

pub const CLI_VERSION: &str = "2.0.0";
pub const SOCKET: &str = "/run/patterm-fake/mcp.sock";
// Where the fake CLI finds the registration and leaves its record.
const DIRECTORY: &str = "FAKE_OPENCODE_DIRECTORY";

// `opencode --version`, `opencode api METHOD ROUTE` and
// `opencode service restart`.
pub fn fake_cli() {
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

pub fn registration_path(directory: &Path) -> PathBuf {
    directory.join("state/opencode/service.json")
}

pub fn registration(directory: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(registration_path(directory)).unwrap()).unwrap()
}

#[derive(Clone)]
pub enum Reply {
    Json(u16, Value),
    /// Close the connection without answering, as a daemon that dies after
    /// taking the request does.
    HangUp,
    /// Take the request and hold it open, as a daemon stalled mid-generation
    /// does.
    Stall,
}

#[derive(Default)]
pub struct Daemon {
    directory: PathBuf,
    password: String,
    /// `METHOD path` and body of every request, in order.
    calls: Vec<(String, Value)>,
    /// Scripted answers by `METHOD path`; anything else gets `{"data":{}}`.
    stubs: HashMap<String, Reply>,
    /// MCP servers by name with their status, for the one directory.
    pub mcp: Vec<(String, String)>,
    /// Servers whose connect fails.
    pub failing: HashSet<String>,
    pub streams: Vec<mpsc::UnboundedSender<String>>,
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
            if let Some(reply) = self.stubs.get(&format!("{method} {path}")) {
                return reply.clone();
            }
            if let Some(name) = name.strip_suffix("/connect") {
                let failed = self.failing.contains(name);
                let status = if failed { "failed" } else { "connected" };
                self.mcp.retain(|(held, _)| held != name);
                self.mcp.push((name.to_owned(), status.to_owned()));
                if failed {
                    let refusal = json!({ "_tag": "McpError", "message": "Could not connect" });
                    return Reply::Json(500, refusal);
                }
            } else if let Some(name) = name.strip_suffix("/disconnect") {
                self.mcp.retain(|(held, _)| held != name);
                self.mcp.push((name.to_owned(), "disabled".to_owned()));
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
        // A page read can be scripted per cursor.
        let cursor = target.split_once('?').and_then(|(_, query)| {
            query
                .split('&')
                .find_map(|pair| pair.strip_prefix("cursor="))
        });
        let paged =
            cursor.and_then(|cursor| self.stubs.get(&format!("{method} {path}#cursor={cursor}")));
        paged
            .or_else(|| self.stubs.get(&format!("{method} {path}")))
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
    } else {
        match reply {
            Reply::Json(status, value) => {
                let value = value.to_string();
                let response = format!(
                    "HTTP/1.1 {status} Fake\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{value}",
                    value.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
            Reply::HangUp => {}
            Reply::Stall => {
                let _ = socket.read_u8().await;
            }
        }
    }
}

pub struct Fake {
    pub scratch: Scratch,
    pub daemon: Arc<Mutex<Daemon>>,
    port: u16,
}

impl Fake {
    pub async fn start(name: &str) -> Self {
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
    pub fn register(&self, password: &str, version: &str) {
        self.daemon.lock().unwrap().password = password.to_owned();
        let registration = json!({
            "url": format!("http://127.0.0.1:{}", self.port),
            "password": password,
            "pid": std::process::id(),
            "version": version,
        });
        std::fs::write(registration_path(&self.scratch.0), registration.to_string()).unwrap();
    }

    pub fn config(&self) -> DaemonConfig {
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

    pub fn client(&self) -> OpenCodeDaemon {
        OpenCodeDaemon::new(self.config())
    }

    pub fn spec(&self, session_id: &str) -> SessionSpec {
        SessionSpec {
            executable: support::executable(),
            cwd: self.scratch.0.clone(),
            session_id: session_id.into(),
            model: None,
            reasoning: None,
            tracked: Vec::new(),
        }
    }

    pub fn launch(&self, resume_id: Option<&str>) -> OpenCodeLaunch {
        OpenCodeLaunch {
            executable: support::executable(),
            cwd: self.scratch.0.clone(),
            resume_id: resume_id.map(str::to_owned),
            name: None,
            context: "Be brief.".into(),
            model: Some("anthropic/claude".into()),
            reasoning: Some("high".into()),
            reconnect_mcp: false,
            auto_approval_managed: false,
        }
    }

    pub fn stub(&self, route: &str, reply: Value) {
        self.reply(route, Reply::Json(200, reply));
    }

    pub fn reply(&self, route: &str, reply: Reply) {
        self.daemon
            .lock()
            .unwrap()
            .stubs
            .insert(route.into(), reply);
    }

    // The bridge and the user's server, connected as after a launch.
    pub fn tools_connected(&self) {
        self.daemon.lock().unwrap().mcp = vec![
            (bridge_name(SOCKET), "connected".into()),
            ("docs".into(), "connected".into()),
        ];
    }

    pub fn emit(&self, kind: &str, data: Value) {
        self.emit_envelope(&json!({ "type": kind, "data": data }));
    }

    /// An event as the daemon frames it, with its own `id` or `created`.
    pub fn emit_envelope(&self, envelope: &Value) {
        let frame = format!("data: {envelope}\n\n");
        self.daemon
            .lock()
            .unwrap()
            .streams
            .retain(|stream| stream.send(frame.clone()).is_ok());
    }

    /// Every request so far as `METHOD path`.
    pub fn log(&self) -> Vec<String> {
        let daemon = self.daemon.lock().unwrap();
        daemon
            .calls
            .iter()
            .map(|(route, _)| route.clone())
            .collect()
    }

    /// The bodies sent to one route.
    pub fn sent(&self, route: &str) -> Vec<Value> {
        let daemon = self.daemon.lock().unwrap();
        let sent = daemon.calls.iter().filter(|(called, _)| called == route);
        sent.map(|(_, body)| body.clone()).collect()
    }

    pub fn cli_calls(&self) -> Vec<Value> {
        std::fs::read_to_string(self.scratch.0.join("cli.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}
