//! The pool of live connections behind code mode, ported from
//! `McpHubService`: lazy, coalesced connects and listings, a tool cache per
//! server, idle stdio reaping, and tool results in TypeScript's shapes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

use regex::Regex;
use rmcp::ClientHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ClientRequest,
    ContentBlock, Implementation, JsonObject, ListToolsRequest, PaginatedRequestParams,
    ServerResult, Tool as McpTool,
};
use rmcp::service::{
    NotificationContext, Peer, RoleClient, RunningServiceCancellationToken, ServiceError,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::task::JoinHandle;

use crate::ServerConfig;
use crate::config::{ServerSource, Transport};
use crate::connect::{ConnectOptions, connect};
use crate::error::Error;
use crate::tokens::Tokens;

const STDIO_IDLE: Duration = Duration::from_secs(5 * 60);
const REAP_INTERVAL: Duration = Duration::from_secs(60);
/// Listing stops after the page that reaches this many tools.
pub(crate) const MAX_TOOLS_PER_SERVER: usize = 1000;

/// A tool as code mode describes it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
}

/// The boolean hints, and only those: other annotation fields are dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalImage {
    pub data: String,
    pub mime_type: String,
}

/// A tool's result: structured content, parsed JSON-looking text, text, or
/// the raw content blocks, with any images alongside.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CallResult {
    pub value: Value,
    pub images: Vec<ExternalImage>,
}

pub type CatalogHook = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub struct HubOptions {
    pub connect: ConnectOptions,
    /// How long an unused stdio server keeps running.
    pub stdio_idle: Duration,
    /// Called when a server says its tool list changed.
    pub on_catalog_changed: Option<CatalogHook>,
}

impl Default for HubOptions {
    fn default() -> Self {
        Self {
            connect: ConnectOptions::default(),
            stdio_idle: STDIO_IDLE,
            on_catalog_changed: None,
        }
    }
}

/// One live connection.
pub struct Connection {
    generation: u64,
    server: ServerConfig,
    peer: Peer<RoleClient>,
    /// Taken once, to close the connection.
    cancel: Mutex<Option<RunningServiceCancellationToken>>,
    tools: Mutex<Option<Arc<Vec<ExternalTool>>>>,
    active: AtomicUsize,
    last_used: Mutex<Instant>,
    closed: AtomicBool,
    /// Replaced by [`Hub::retire`]: closed when its last call finishes.
    retiring: AtomicBool,
}

impl Connection {
    pub fn server(&self) -> &ServerConfig {
        &self.server
    }

    pub fn active_calls(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    fn touch(&self) {
        *lock(&self.last_used) = Instant::now();
    }

    fn shut(&self) {
        self.closed.store(true, Ordering::SeqCst);
        *lock(&self.tools) = None;
        if let Some(cancel) = lock(&self.cancel).take() {
            cancel.cancel();
        }
    }

    fn tools(&self) -> Option<Arc<Vec<ExternalTool>>> {
        lock(&self.tools).clone()
    }
}

/// A call target resolved on a live connection: the descriptor (with its
/// annotations, for permission checks) came from this same connection.
pub struct PreparedCall {
    pub connection: Arc<Connection>,
    pub tool: Option<ExternalTool>,
    pub available: Vec<String>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct HubInner {
    servers: Arc<dyn ServerSource>,
    tokens: Tokens,
    options: HubOptions,
    clients: Mutex<HashMap<String, Arc<Connection>>>,
    catalogues: Mutex<HashMap<String, Arc<Vec<ExternalTool>>>>,
    connecting: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    listing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    generation: AtomicU64,
    reaper: Mutex<Option<JoinHandle<()>>>,
}

/// Pools connections to external servers. Cheap to clone. Create it inside
/// a Tokio runtime: it starts the idle reaper.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<HubInner>,
}

/// The hub's side of each connection: tool-list notifications, and no
/// elicitation (the default handler declines, and nothing is advertised).
struct HubHandler {
    hub: Weak<HubInner>,
    server_id: String,
    generation: u64,
}

impl ClientHandler for HubHandler {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("patterm-hub", "0.1.0"),
        )
    }

    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        if let Some(current) = lock(&hub.clients).get(&self.server_id)
            && current.generation == self.generation
        {
            *lock(&current.tools) = None;
        }
        lock(&hub.catalogues).remove(&self.server_id);
        if let Some(hook) = &hub.options.on_catalog_changed {
            hook(&self.server_id);
        }
    }
}

fn keyed_lock(
    locks: &Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    key: &str,
) -> Arc<tokio::sync::Mutex<()>> {
    lock(locks).entry(key.to_owned()).or_default().clone()
}

/// Counts a call as active for as long as it runs, including when its
/// caller drops it to cancel.
struct ActiveCall<'a>(&'a Connection);

impl Drop for ActiveCall<'_> {
    fn drop(&mut self) {
        let last = self.0.active.fetch_sub(1, Ordering::SeqCst) == 1;
        self.0.touch();
        if last && self.0.retiring.load(Ordering::SeqCst) {
            self.0.shut();
        }
    }
}

impl Hub {
    pub fn new(servers: Arc<dyn ServerSource>, tokens: Tokens, options: HubOptions) -> Self {
        let idle = options.stdio_idle;
        let inner = Arc::new(HubInner {
            servers,
            tokens,
            options,
            clients: Mutex::default(),
            catalogues: Mutex::default(),
            connecting: Mutex::default(),
            listing: Mutex::default(),
            generation: AtomicU64::new(0),
            reaper: Mutex::default(),
        });
        let weak = Arc::downgrade(&inner);
        let every = REAP_INTERVAL.min((idle / 2).max(Duration::from_secs(1)));
        let reaper = tokio::spawn(async move {
            let mut ticks = tokio::time::interval(every);
            ticks.tick().await;
            loop {
                ticks.tick().await;
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let idle_since = Instant::now().checked_sub(idle);
                let stale: Vec<_> = lock(&inner.clients)
                    .iter()
                    .filter(|(_, entry)| {
                        matches!(entry.server.transport, Transport::Stdio { .. })
                            && entry.active_calls() == 0
                            && idle_since.is_some_and(|cutoff| *lock(&entry.last_used) < cutoff)
                    })
                    .map(|(id, entry)| (id.clone(), entry.clone()))
                    .collect();
                for (id, entry) in stale {
                    close(&inner, &id, &entry);
                }
            }
        });
        *lock(&inner.reaper) = Some(reaper);
        Self { inner }
    }

    /// The last tool list fetched for a server, without connecting.
    pub fn cached_tools(&self, server_id: &str) -> Option<Arc<Vec<ExternalTool>>> {
        lock(&self.inner.catalogues).get(server_id).cloned()
    }

    /// The server's tools, connecting and listing if needed. `refresh`
    /// lists again even when cached.
    pub async fn list_tools(
        &self,
        server_id: &str,
        refresh: bool,
    ) -> Result<Arc<Vec<ExternalTool>>, Error> {
        if !refresh && let Some(tools) = self.live(server_id).and_then(|entry| entry.tools()) {
            return Ok(tools);
        }
        let gate = keyed_lock(&self.inner.listing, server_id);
        let _guard = gate.lock().await;
        if !refresh && let Some(tools) = self.live(server_id).and_then(|entry| entry.tools()) {
            return Ok(tools);
        }
        let entry = self.client(server_id).await?;
        self.fetch_tools(server_id, &entry).await
    }

    /// Acquires a live connection and the named tool's descriptor from it.
    pub async fn prepare_call(
        &self,
        server_id: &str,
        tool_name: &str,
    ) -> Result<PreparedCall, Error> {
        let entry = self.client(server_id).await?;
        entry.touch();
        let tools = match entry.tools() {
            Some(tools) => tools,
            None => self.fetch_tools(server_id, &entry).await?,
        };
        Ok(PreparedCall {
            tool: tools.iter().find(|tool| tool.name == tool_name).cloned(),
            available: tools.iter().map(|tool| tool.name.clone()).collect(),
            connection: entry,
        })
    }

    /// Runs a tool on a prepared connection. Drop the future to cancel: the
    /// server is sent `notifications/cancelled`.
    pub async fn dispatch_call(
        &self,
        connection: &Arc<Connection>,
        tool_name: &str,
        arguments: JsonObject,
    ) -> Result<CallResult, Error> {
        let name = &connection.server.name;
        if connection.closed.load(Ordering::SeqCst) {
            return Err(Error::Request(format!(
                "{name} disconnected before {tool_name} could run"
            )));
        }
        connection.active.fetch_add(1, Ordering::SeqCst);
        let _active = ActiveCall(connection);
        connection.touch();
        let params = CallToolRequestParams::new(tool_name.to_owned()).with_arguments(arguments);
        match connection.peer.call_tool(params).await {
            Ok(result) => normalise_result(result, name, tool_name),
            Err(error) => {
                if connection.closed.load(Ordering::SeqCst) || transport_closed(&error) {
                    close(&self.inner, &connection.server.id, connection);
                }
                Err(Error::Request(error.to_string()))
            }
        }
    }

    pub async fn call_tool(
        &self,
        server_id: &str,
        tool_name: &str,
        arguments: JsonObject,
    ) -> Result<CallResult, Error> {
        let entry = self.client(server_id).await?;
        self.dispatch_call(&entry, tool_name, arguments).await
    }

    /// Forgets a server's tools and closes its connection, for when its
    /// configuration changes or it is signed out. The next use reconnects.
    pub fn invalidate(&self, server_id: &str) {
        lock(&self.inner.catalogues).remove(server_id);
        let existing = lock(&self.inner.clients).get(server_id).cloned();
        if let Some(entry) = existing {
            close(&self.inner, server_id, &entry);
        }
    }

    /// Sends new calls to a fresh connection and lets calls in flight finish
    /// on the old one, for a server whose open connection is out of date.
    pub fn retire(&self, server_id: &str) {
        lock(&self.inner.catalogues).remove(server_id);
        let Some(entry) = lock(&self.inner.clients).remove(server_id) else {
            return;
        };
        entry.retiring.store(true, Ordering::SeqCst);
        if entry.active_calls() == 0 {
            entry.shut();
        }
    }

    /// Closes every connection and stops the reaper.
    pub fn dispose(&self) {
        if let Some(reaper) = lock(&self.inner.reaper).take() {
            reaper.abort();
        }
        let entries: Vec<_> = lock(&self.inner.clients).drain().collect();
        for (_, entry) in entries {
            entry.closed.store(true, Ordering::SeqCst);
            if let Some(cancel) = lock(&entry.cancel).take() {
                cancel.cancel();
            }
        }
        lock(&self.inner.catalogues).clear();
    }

    fn live(&self, server_id: &str) -> Option<Arc<Connection>> {
        lock(&self.inner.clients)
            .get(server_id)
            .filter(|entry| !entry.closed.load(Ordering::SeqCst))
            .cloned()
    }

    async fn client(&self, server_id: &str) -> Result<Arc<Connection>, Error> {
        if let Some(entry) = self.live(server_id) {
            return Ok(entry);
        }
        let gate = keyed_lock(&self.inner.connecting, server_id);
        let _guard = gate.lock().await;
        if let Some(entry) = self.live(server_id) {
            return Ok(entry);
        }
        let server = self
            .inner
            .servers
            .server(server_id)
            .await
            .ok_or_else(|| Error::UnknownServer(server_id.to_owned()))?;
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst);
        let handler = HubHandler {
            hub: Arc::downgrade(&self.inner),
            server_id: server_id.to_owned(),
            generation,
        };
        let service = connect(
            &server,
            &self.inner.tokens,
            handler,
            &self.inner.options.connect,
        )
        .await?;
        let entry = Arc::new(Connection {
            generation,
            peer: service.peer().clone(),
            cancel: Mutex::new(Some(service.cancellation_token())),
            server,
            tools: Mutex::default(),
            active: AtomicUsize::new(0),
            last_used: Mutex::new(Instant::now()),
            closed: AtomicBool::new(false),
            retiring: AtomicBool::new(false),
        });
        lock(&self.inner.clients).insert(server_id.to_owned(), entry.clone());
        let transport = match entry.server.transport {
            Transport::Http { .. } => "http",
            Transport::Stdio { .. } => "stdio",
        };
        tracing::info!(server_id, name = %entry.server.name, transport, "MCP hub connected");
        // When the connection ends on its own, forget it.
        let weak = Arc::downgrade(&self.inner);
        let watched = entry.clone();
        let id = server_id.to_owned();
        tokio::spawn(async move {
            let _ = service.waiting().await;
            if let Some(inner) = weak.upgrade() {
                close(&inner, &id, &watched);
            }
        });
        Ok(entry)
    }

    async fn fetch_tools(
        &self,
        server_id: &str,
        entry: &Arc<Connection>,
    ) -> Result<Arc<Vec<ExternalTool>>, Error> {
        entry.touch();
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            // Straight to the server: rmcp's own list cache would answer a
            // refresh from memory.
            let request = ClientRequest::ListToolsRequest(ListToolsRequest::with_param(
                PaginatedRequestParams::default().with_cursor(cursor.clone()),
            ));
            let page = match entry.peer.send_request(request).await {
                Ok(ServerResult::ListToolsResult(page)) => page,
                Ok(_) => {
                    return Err(Error::Request(format!(
                        "{} sent an unexpected tool list",
                        entry.server.name
                    )));
                }
                Err(error) => {
                    if entry.closed.load(Ordering::SeqCst) || transport_closed(&error) {
                        close(&self.inner, server_id, entry);
                    }
                    return Err(Error::Request(error.to_string()));
                }
            };
            for tool in &page.tools {
                tools.push(external_tool(tool));
            }
            cursor = page.next_cursor.clone().filter(|cursor| !cursor.is_empty());
            if cursor.is_none() || tools.len() >= MAX_TOOLS_PER_SERVER {
                break;
            }
        }
        entry.touch();
        let tools = Arc::new(tools);
        if !entry.closed.load(Ordering::SeqCst) {
            *lock(&entry.tools) = Some(tools.clone());
            lock(&self.inner.catalogues).insert(server_id.to_owned(), tools.clone());
        }
        Ok(tools)
    }
}

fn close(inner: &HubInner, server_id: &str, entry: &Arc<Connection>) {
    entry.closed.store(true, Ordering::SeqCst);
    *lock(&entry.tools) = None;
    {
        let mut clients = lock(&inner.clients);
        if clients
            .get(server_id)
            .is_some_and(|current| Arc::ptr_eq(current, entry))
        {
            clients.remove(server_id);
            lock(&inner.catalogues).remove(server_id);
        }
    }
    if let Some(cancel) = lock(&entry.cancel).take() {
        cancel.cancel();
    }
}

static CLOSED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)closed|eof|broken pipe|disconnected|ECONNRESET|EPIPE|not connected")
        .unwrap_or_else(|_| unreachable!("the pattern is a literal"))
});

fn transport_closed(error: &ServiceError) -> bool {
    matches!(
        error,
        ServiceError::TransportClosed | ServiceError::TransportSend(_)
    ) || CLOSED.is_match(&error.to_string())
}

fn external_tool(tool: &McpTool) -> ExternalTool {
    let input_schema = Value::Object(tool.input_schema.as_ref().clone());
    let annotations = tool.annotations.as_ref().map(|raw| ToolAnnotations {
        read_only_hint: raw.read_only_hint,
        destructive_hint: raw.destructive_hint,
        idempotent_hint: raw.idempotent_hint,
        open_world_hint: raw.open_world_hint,
    });
    ExternalTool {
        name: tool.name.as_ref().to_owned(),
        description: tool.description.as_deref().unwrap_or_default().to_owned(),
        input_schema,
        annotations,
    }
}

fn normalise_result(
    response: CallToolResult,
    server_name: &str,
    tool_name: &str,
) -> Result<CallResult, Error> {
    let mut texts: Vec<&str> = Vec::new();
    let mut images = Vec::new();
    let mut other = 0usize;
    for block in &response.content {
        match block {
            ContentBlock::Text(text) => texts.push(&text.text),
            ContentBlock::Image(image) => images.push(ExternalImage {
                data: image.data.clone(),
                mime_type: image.mime_type.clone(),
            }),
            _ => other += 1,
        }
    }
    finish_normalise(
        NormaliseInput {
            is_error: response.is_error,
            structured_content: response.structured_content,
            texts,
            images,
            other,
            server_name,
            tool_name,
        },
        || serde_json::to_value(&response.content).unwrap_or(Value::Array(Vec::new())),
    )
}

/// TypeScript's `parseCallToolResponse`, over the result's JSON.
pub fn normalise(
    response: &Value,
    server_name: &str,
    tool_name: &str,
) -> Result<CallResult, Error> {
    let empty = Map::new();
    let response = response.as_object().unwrap_or(&empty);
    let blocks: &[Value] = response
        .get("content")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let mut texts: Vec<&str> = Vec::new();
    let mut images = Vec::new();
    let mut other = 0usize;
    for block in blocks {
        let Some(item) = block.as_object() else {
            continue;
        };
        let kind = item.get("type").and_then(Value::as_str);
        match (
            kind,
            item.get("text"),
            item.get("data"),
            item.get("mimeType"),
        ) {
            (Some("text"), Some(Value::String(text)), _, _) => texts.push(text),
            (Some("image"), _, Some(Value::String(data)), Some(Value::String(mime_type))) => {
                images.push(ExternalImage {
                    data: data.clone(),
                    mime_type: mime_type.clone(),
                });
            }
            _ => other += 1,
        }
    }
    finish_normalise(
        NormaliseInput {
            is_error: response.get("isError").and_then(Value::as_bool),
            structured_content: response
                .get("structuredContent")
                .filter(|structured| !structured.is_null())
                .cloned(),
            texts,
            images,
            other,
            server_name,
            tool_name,
        },
        || Value::Array(blocks.to_vec()),
    )
}

struct NormaliseInput<'a> {
    is_error: Option<bool>,
    structured_content: Option<Value>,
    texts: Vec<&'a str>,
    images: Vec<ExternalImage>,
    other: usize,
    server_name: &'a str,
    tool_name: &'a str,
}

fn finish_normalise(
    input: NormaliseInput<'_>,
    fallback_content: impl FnOnce() -> Value,
) -> Result<CallResult, Error> {
    let NormaliseInput {
        is_error,
        structured_content,
        texts,
        images,
        other,
        server_name,
        tool_name,
    } = input;
    if is_error == Some(true) {
        let message = texts.join("\n");
        let message = message.trim();
        return Err(Error::Tool(if message.is_empty() {
            format!("{server_name}.{tool_name} returned an error")
        } else {
            message.to_owned()
        }));
    }
    if let Some(structured) = structured_content
        && !structured.is_null()
    {
        return Ok(CallResult {
            value: structured,
            images,
        });
    }
    if texts.len() == 1 && other == 0 {
        let text = texts[0];
        let trimmed = text.trim();
        let json_like = (trimmed.starts_with('{') && trimmed.ends_with('}'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']'));
        if json_like && let Ok(value) = serde_json::from_str(trimmed) {
            return Ok(CallResult { value, images });
        }
        return Ok(CallResult {
            value: Value::String(text.to_owned()),
            images,
        });
    }
    if !texts.is_empty() && other == 0 {
        return Ok(CallResult {
            value: Value::String(texts.join("\n")),
            images,
        });
    }
    if texts.is_empty() && other == 0 && !images.is_empty() {
        return Ok(CallResult {
            value: json!({ "images": images.len() }),
            images,
        });
    }
    Ok(CallResult {
        value: fallback_content(),
        images,
    })
}
