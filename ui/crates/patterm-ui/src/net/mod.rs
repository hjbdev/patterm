//! Cross-target network transport for talking to `patterm-server` (HTTP + `/api/events` WebSocket).

#[cfg(not(target_arch = "wasm32"))]
pub mod native;
#[cfg(target_arch = "wasm32")]
pub mod web;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub enum NetCommand {
    #[cfg(target_os = "android")]
    SavePreview(u64, String),
    #[cfg(target_os = "android")]
    /// `seq` names a checkpoint write the worker answers with `CacheSaved`; 0 for none.
    Cache {
        generation: u64,
        key: String,
        write: Option<String>,
        seq: u64,
    },
    SignIn {
        password: String,
    },
    Rpc {
        id: String,
        tool: String,
        arguments: Value,
    },
    HttpGet {
        id: String,
        path: String,
    },
    HttpPost {
        id: String,
        path: String,
        body: Option<Value>,
    },
    /// `POST` a picked file's bytes (`application/octet-stream`), as `POST /api/upload` takes.
    /// The transport reads the handle off the UI thread.
    HttpUpload {
        id: String,
        path: String,
        file: UploadFile,
    },
    HttpPut {
        id: String,
        path: String,
        body: Option<Value>,
    },
    HttpDelete {
        id: String,
        path: String,
    },
    TerminalSubscribe {
        process_id: String,
        cols: u16,
        rows: u16,
        subscribe_seq: u32,
    },
    TerminalResize {
        process_id: String,
        cols: u16,
        rows: u16,
        resize_seq: u32,
    },
    TerminalInput {
        process_id: String,
        data: String,
    },
    TerminalControlClaim {
        process_id: String,
    },
    Reconnect,
}

#[derive(Clone, Debug)]
pub enum NetEvent {
    #[cfg(target_os = "android")]
    ProjectPreview(Vec<(String, usize)>),
    #[cfg(target_os = "android")]
    SavedLibrary {
        threads: Vec<crate::state::SavedThread>,
        reader: std::sync::mpsc::SyncSender<crate::state::SavedThread>,
    },
    #[cfg(target_os = "android")]
    SavedExcerpt(crate::state::SavedThread, Vec<(bool, String)>),
    #[cfg(target_os = "android")]
    CacheReady(u64),
    #[cfg(target_os = "android")]
    Cached {
        generation: u64,
        key: String,
        json: String,
    },
    /// Whether the store wrote checkpoint `seq`. Dropped and refused writes answer false.
    #[cfg(target_os = "android")]
    CacheSaved {
        seq: u64,
        ok: bool,
    },
    AuthRequired {
        detail: String,
    },
    Connected,
    Disconnected {
        reason: String,
    },
    RpcReply {
        id: String,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    },
    ServerPush {
        kind: String,
        payload: Value,
    },
    TerminalFrame(Vec<u8>),
}

pub type EventSink = Arc<dyn Fn(NetEvent) + Send + Sync>;

/// A file to upload: a handle from a picker or a native paste, or a file a browser paste
/// listed, which only the page can read.
#[derive(Clone, Debug)]
pub enum UploadFile {
    Handle(rune::FileHandle),
    Web(rune::WebFile),
}

impl UploadFile {
    /// The files on a clipboard, if any. A browser lists a pasted image both as a file and as
    /// an image, so files win.
    pub fn from_clipboard(content: &rune::ClipboardContent) -> Vec<Self> {
        if !content.web_files().is_empty() {
            return content.web_files().iter().cloned().map(Self::Web).collect();
        }
        if !content.files().is_empty() {
            return content
                .files()
                .iter()
                .map(|path| Self::Handle(rune::FileHandle::from_path(path.clone())))
                .collect();
        }
        content
            .image()
            .map(|image| {
                Self::Handle(
                    rune::FileHandle::from_bytes("image.png", image.png().to_vec())
                        .with_mime("image/png"),
                )
            })
            .into_iter()
            .collect()
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Handle(file) => file.name(),
            Self::Web(file) => file.name(),
        }
    }

    pub fn size(&self) -> Option<u64> {
        match self {
            Self::Handle(file) => file.size(),
            Self::Web(file) => Some(file.size()),
        }
    }
}

// Never carry input or commands across a socket boundary. Requests with
// a waiting UI owner receive a definite rejection because nothing was sent.
fn reject_unsent(cmd: NetCommand, sink: &EventSink) {
    match cmd {
        NetCommand::Rpc { id, .. }
        | NetCommand::HttpGet { id, .. }
        | NetCommand::HttpPost { id, .. }
        | NetCommand::HttpPut { id, .. }
        | NetCommand::HttpDelete { id, .. }
        | NetCommand::HttpUpload { id, .. } => sink(NetEvent::RpcReply {
            id,
            ok: false,
            result: None,
            error: Some("Not sent. The connection changed.".into()),
        }),
        _ => {}
    }
}

fn reject_pending(pending: &mut HashMap<u64, String>, sink: &EventSink) {
    for (_, id) in pending.drain() {
        sink(NetEvent::RpcReply {
            id,
            ok: false,
            result: None,
            error: Some("Connection lost. Delivery unknown. Check before retrying.".into()),
        });
    }
}

#[derive(Clone)]
pub struct NetClient {
    blocked: Arc<AtomicBool>,
    sink: EventSink,
    server_url: String,
    #[cfg(not(target_arch = "wasm32"))]
    inner: native::NativeNet,
    #[cfg(target_arch = "wasm32")]
    inner: web::WebNet,
}

impl NetClient {
    pub fn connect(server_url: String, sink: EventSink) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let inner = native::NativeNet::start(server_url.clone(), sink.clone());
            Self {
                server_url,
                inner,
                sink,
                blocked: Arc::default(),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let inner = web::WebNet::start(server_url.clone(), sink.clone());
            Self {
                server_url,
                inner,
                sink,
                blocked: Arc::default(),
            }
        }
    }

    pub fn server_url(&self) -> &str {
        &self.server_url
    }

    pub fn session_cookie(&self) -> Option<String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.inner.session_cookie()
        }
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
    }

    pub fn block_writes(&self, blocked: bool) {
        self.blocked.store(blocked, Ordering::Release);
    }

    pub fn send(&self, cmd: NetCommand) {
        // An offline workspace remains interactive. Refuse writes even if the
        // transport has already opened a new socket ahead of the UI.
        if self.blocked.load(Ordering::Acquire) {
            match &cmd {
                NetCommand::Reconnect | NetCommand::SignIn { .. } | NetCommand::HttpGet { .. } => {}
                #[cfg(target_os = "android")]
                NetCommand::SavePreview(..) | NetCommand::Cache { .. } => {}
                _ => return reject_unsent(cmd, &self.sink),
            }
        }
        self.inner.send(cmd);
    }
}

pub fn default_server_url() -> String {
    #[cfg(target_os = "android")]
    {
        crate::android::server_url()
    }
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    {
        crate::desktop::server_url()
    }
    #[cfg(target_arch = "wasm32")]
    {
        String::new()
    }
}

pub(crate) fn origin_of(server_url: &str) -> String {
    let trimmed = server_url.trim().trim_end_matches('/');
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let host = rest.split('/').next().unwrap_or(rest);
        format!("{scheme}://{host}")
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn ws_url_of(server_url: &str, client: &str) -> String {
    let origin = origin_of(server_url);
    let base = if let Some(rest) = origin.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = origin.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        origin
    };
    format!("{base}{}", ws_path(client))
}

/// `client` names this running app, so the server lets a new connection replace one it
/// hasn't noticed is dead, with what that one controlled.
pub(crate) fn ws_path(client: &str) -> String {
    format!("/api/events?client={client}")
}

pub(crate) fn build_ws_payload(ws_id: u64, cmd: &NetCommand) -> Option<(String, String)> {
    let (client_id, channel, args) = match cmd {
        #[cfg(target_os = "android")]
        NetCommand::SavePreview(..) | NetCommand::Cache { .. } => return None,
        NetCommand::Rpc {
            id,
            tool,
            arguments,
        } => (id.clone(), tool.as_str(), arguments.clone()),
        NetCommand::TerminalSubscribe {
            process_id,
            cols,
            rows,
            subscribe_seq,
        } => (
            format!("__term_sub:{subscribe_seq}"),
            "patterm:terminal:subscribe",
            json!({
                "process_id": process_id,
                "subscribed": true,
                "cols": (*cols).max(1),
                "rows": (*rows).max(1),
                "resize_seq": subscribe_seq,
            }),
        ),
        NetCommand::TerminalResize {
            process_id,
            cols,
            rows,
            resize_seq,
        } => (
            format!("__term_resize:{process_id}"),
            "patterm:terminal:resize",
            json!({
                "process_id": process_id,
                "cols": (*cols).max(1),
                "rows": (*rows).max(1),
                "resize_seq": resize_seq,
            }),
        ),
        NetCommand::TerminalInput { process_id, data } => (
            format!("__term_input:{process_id}"),
            "patterm:terminal:input",
            json!({
                "process_id": process_id,
                "kind": "text",
                "text": data,
            }),
        ),
        NetCommand::TerminalControlClaim { process_id } => (
            format!("__term_claim:{process_id}"),
            "patterm:terminal:take-control",
            json!({ "process_id": process_id }),
        ),
        NetCommand::SignIn { .. }
        | NetCommand::HttpGet { .. }
        | NetCommand::HttpPost { .. }
        | NetCommand::HttpUpload { .. }
        | NetCommand::HttpPut { .. }
        | NetCommand::HttpDelete { .. }
        | NetCommand::Reconnect => {
            return None;
        }
    };

    let req = json!({
        "id": ws_id,
        "channel": channel,
        "args": args,
    });
    Some((client_id, req.to_string()))
}

pub(crate) fn parse_ws_text(text: &str, pending: &mut HashMap<u64, String>) -> Option<NetEvent> {
    let val: Value = serde_json::from_str(text).ok()?;
    if let Some(kind) = val.get("event").and_then(Value::as_str) {
        let payload = val.get("payload").cloned().unwrap_or(Value::Null);
        return Some(NetEvent::ServerPush {
            kind: kind.to_owned(),
            payload,
        });
    }

    let ws_id = val.get("id").and_then(Value::as_u64);
    let client_id = ws_id.and_then(|id| pending.remove(&id));

    if let Some(err) = val.get("error").and_then(Value::as_str) {
        return Some(NetEvent::RpcReply {
            id: client_id.unwrap_or_else(|| "__ws_error".to_owned()),
            ok: false,
            result: None,
            error: Some(err.to_owned()),
        });
    }

    if let Some(result) = val.get("result")
        && let Some(id) = client_id
    {
        return Some(NetEvent::RpcReply {
            id,
            ok: true,
            result: Some(result.clone()),
            error: None,
        });
    }

    None
}

#[cfg(target_arch = "wasm32")]
pub(crate) enum LogoSource {
    Candidate(String),
    Upload(rune::FileHandle),
}

/// Prepared-image request ids for bot avatar pictures (centre-cropped square),
/// as opposed to project logo requests (`project_raster:`).
pub(crate) const BOT_PICTURE_ID_PREFIX: &str = "settings:bot_picture:";
