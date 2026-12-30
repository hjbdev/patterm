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
    ContentBlock, CustomRequest, CustomResult, ExtensionCapabilities, Implementation, JsonObject,
    ListToolsRequest, PaginatedRequestParams, ReadResourceRequest, ReadResourceRequestParams,
    ResourceContents, ServerResult, Tool as McpTool,
};
use rmcp::service::{
    NotificationContext, Peer, RoleClient, RunningServiceCancellationToken, ServiceError,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::ServerConfig;
use crate::apps::{
    RawCallResult, ToolUiMeta, UI_EXTENSION_ID, UiResource, client_extension_capability,
    parse_ui_resource, server_supports_ui,
};
use crate::config::{ServerSource, Transport};
use crate::connect::{ConnectOptions, connect};
use crate::error::Error;
use crate::events::{
    DEFAULT_POLL_INTERVAL, EVENTS_EXTENSION_ID, EventHook, ExternalEvent, MAX_EVENTS_PER_POLL,
    MAX_POLL_INTERVAL, MIN_POLL_INTERVAL, PollResponse, parse_pollable_events,
    server_supports_events,
};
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui: Option<ToolUiMeta>,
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
    /// Called for each event polled from a server that advertised
    /// `io.modelcontextprotocol/events`. When `None`, the hub neither
    /// advertises the extension nor polls events.
    pub on_event: Option<EventHook>,
    /// Event names to subscribe to when listed with `"poll"` delivery.
    pub event_names: Vec<String>,
    /// Called when an event-capable connection closes unexpectedly (not
    /// retired, invalidated, or disposed).
    pub on_event_disconnect: Option<CatalogHook>,
    pub min_poll_interval: Duration,
    pub max_poll_interval: Duration,
    pub default_poll_interval: Duration,
    /// Advertise the MCP Apps UI extension (`io.modelcontextprotocol/ui`)
    /// during `initialize` so servers may expose `ui://` tools and resources.
    pub advertise_ui: bool,
}

impl Default for HubOptions {
    fn default() -> Self {
        Self {
            connect: ConnectOptions::default(),
            stdio_idle: STDIO_IDLE,
            on_catalog_changed: None,
            on_event: None,
            event_names: Vec::new(),
            on_event_disconnect: None,
            min_poll_interval: MIN_POLL_INTERVAL,
            max_poll_interval: MAX_POLL_INTERVAL,
            default_poll_interval: DEFAULT_POLL_INTERVAL,
            advertise_ui: false,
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
    /// Closed by [`Hub::invalidate`] or [`Hub::dispose`]: never triggers
    /// unexpected-disconnect reconnects.
    intentional_close: AtomicBool,
    identity_generation: u64,
    supports_events: bool,
    supports_ui: bool,
    events_list_unavailable: AtomicBool,
    polling: AtomicBool,
    poll_stop: watch::Sender<bool>,
}

impl Connection {
    pub fn server(&self) -> &ServerConfig {
        &self.server
    }

    pub fn active_calls(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    pub fn supports_events(&self) -> bool {
        self.supports_events
    }

    pub fn supports_ui(&self) -> bool {
        self.supports_ui
    }

    fn touch(&self) {
        *lock(&self.last_used) = Instant::now();
    }

    fn shut(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.poll_stop.send(true);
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
    cursors: Mutex<HashMap<(String, String), (u64, String)>>,
    connecting: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    listing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    generation: AtomicU64,
    reaper: Mutex<Option<JoinHandle<()>>>,
}

impl HubInner {
    fn events_enabled(&self) -> bool {
        self.options.on_event.is_some() && !self.options.event_names.is_empty()
    }
}

/// Pools connections to external servers. Cheap to clone. Create it inside
/// a Tokio runtime: it starts the idle reaper.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<HubInner>,
}

/// The hub's side of each connection: tool-list notifications, optional
/// MCP events extension advertisement (only when an event handler is wired),
/// and no elicitation (the default handler declines, and nothing is advertised).
struct HubHandler {
    hub: Weak<HubInner>,
    server_id: String,
    generation: u64,
    advertise_events: bool,
    advertise_ui: bool,
}

impl ClientHandler for HubHandler {
    fn get_info(&self) -> ClientConfig {
        let mut capabilities = ClientCapabilities::default();
        if self.advertise_events || self.advertise_ui {
            let mut extensions = ExtensionCapabilities::new();
            if self.advertise_events {
                extensions.insert(EVENTS_EXTENSION_ID.to_owned(), JsonObject::new());
            }
            if self.advertise_ui {
                extensions.insert(UI_EXTENSION_ID.to_owned(), client_extension_capability());
            }
            capabilities.extensions = Some(extensions);
        }
        ClientConfig::new(capabilities, Implementation::new("patterm-hub", "0.1.0"))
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
            cursors: Mutex::default(),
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
                            && !entry.polling.load(Ordering::SeqCst)
                            && entry.active_calls() == 0
                            && idle_since.is_some_and(|cutoff| *lock(&entry.last_used) < cutoff)
                    })
                    .map(|(id, entry)| (id.clone(), entry.clone()))
                    .collect();
                for (id, entry) in stale {
                    entry.intentional_close.store(true, Ordering::SeqCst);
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
            available: tools
                .iter()
                .filter(|tool| {
                    tool.ui
                        .as_ref()
                        .is_none_or(crate::ToolUiMeta::visible_to_model)
                })
                .map(|tool| tool.name.clone())
                .collect(),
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
        let (normalised, _) = self
            .dispatch_call_with_raw(connection, tool_name, arguments)
            .await?;
        Ok(normalised)
    }

    /// Runs a tool on a prepared connection and returns both the normalised
    /// code-mode value and the raw MCP `CallToolResult` (needed for MCP Apps).
    pub async fn dispatch_call_with_raw(
        &self,
        connection: &Arc<Connection>,
        tool_name: &str,
        arguments: JsonObject,
    ) -> Result<(CallResult, RawCallResult), Error> {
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
            Ok(result) => {
                let raw = RawCallResult::from_rmcp(&result);
                let normalised = normalise_result(result, name, tool_name)?;
                Ok((normalised, raw))
            }
            Err(error) => {
                if connection.closed.load(Ordering::SeqCst) || transport_closed(&error) {
                    close(&self.inner, &connection.server.id, connection);
                }
                Err(Error::Request(error.to_string()))
            }
        }
    }

    /// Runs a tool on a prepared connection and returns the raw MCP
    /// `CallToolResult` without collapsing `isError: true` into `Err`, so an
    /// MCP App view receives tool errors in spec format.
    pub async fn dispatch_call_raw(
        &self,
        connection: &Arc<Connection>,
        tool_name: &str,
        arguments: JsonObject,
    ) -> Result<RawCallResult, Error> {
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
            Ok(result) => Ok(RawCallResult::from_rmcp(&result)),
            Err(error) => {
                if connection.closed.load(Ordering::SeqCst) || transport_closed(&error) {
                    close(&self.inner, &connection.server.id, connection);
                }
                Err(Error::Request(error.to_string()))
            }
        }
    }

    /// Reads an MCP resource (`resources/read`) from a server.
    pub async fn read_resource(
        &self,
        server_id: &str,
        uri: &str,
    ) -> Result<Vec<ResourceContents>, Error> {
        let connection = self.client(server_id).await?;
        let name = &connection.server.name;
        if connection.closed.load(Ordering::SeqCst) {
            return Err(Error::Request(format!(
                "{name} disconnected before reading {uri}"
            )));
        }
        connection.active.fetch_add(1, Ordering::SeqCst);
        let _active = ActiveCall(&connection);
        connection.touch();
        let request = ClientRequest::ReadResourceRequest(ReadResourceRequest::new(
            ReadResourceRequestParams::new(uri.to_owned()),
        ));
        match connection.peer.send_request(request).await {
            Ok(ServerResult::ReadResourceResult(result)) => Ok(result.contents),
            Ok(_) => Err(Error::Request(format!(
                "{name} sent an unexpected resource response"
            ))),
            Err(error) => {
                if connection.closed.load(Ordering::SeqCst) || transport_closed(&error) {
                    close(&self.inner, server_id, &connection);
                }
                Err(Error::Request(error.to_string()))
            }
        }
    }

    /// Reads and validates an MCP App `ui://` resource (`text/html;profile=mcp-app`).
    pub async fn read_ui_resource(&self, server_id: &str, uri: &str) -> Result<UiResource, Error> {
        let contents = self.read_resource(server_id, uri).await?;
        parse_ui_resource(uri, &contents)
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

    /// Connects (or reuses a live connection) so the server completes
    /// `initialize` and starts event polling if negotiated. Returns whether
    /// the connected server advertised `io.modelcontextprotocol/events`.
    pub async fn connect_server(&self, server_id: &str) -> Result<bool, Error> {
        let entry = self.client(server_id).await?;
        Ok(entry.supports_events)
    }

    /// Drops saved event cursors for `server_id`, e.g. on sign-out, new
    /// sign-in, deletion, or endpoint change.
    pub fn clear_cursors(&self, server_id: &str) {
        lock(&self.inner.cursors).retain(|(id, _), _| id != server_id);
    }

    /// Forgets a server's tools and closes its connection, for when its
    /// configuration changes or it is signed out. The next use reconnects.
    pub fn invalidate(&self, server_id: &str) {
        lock(&self.inner.catalogues).remove(server_id);
        let existing = lock(&self.inner.clients).get(server_id).cloned();
        if let Some(entry) = existing {
            entry.intentional_close.store(true, Ordering::SeqCst);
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
        let _ = entry.poll_stop.send(true);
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
            entry.intentional_close.store(true, Ordering::SeqCst);
            entry.closed.store(true, Ordering::SeqCst);
            let _ = entry.poll_stop.send(true);
            if let Some(cancel) = lock(&entry.cancel).take() {
                cancel.cancel();
            }
        }
        lock(&self.inner.catalogues).clear();
        lock(&self.inner.cursors).clear();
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
        let identity_generation = self.inner.tokens.identity_generation(server_id);
        let advertise_events = self.inner.events_enabled();
        let advertise_ui = self.inner.options.advertise_ui;
        let handler = HubHandler {
            hub: Arc::downgrade(&self.inner),
            server_id: server_id.to_owned(),
            generation,
            advertise_events,
            advertise_ui,
        };
        let service = connect(
            &server,
            &self.inner.tokens,
            handler,
            &self.inner.options.connect,
        )
        .await?;
        let supports_events =
            advertise_events && server_supports_events(service.peer().peer_info().as_deref());
        let supports_ui = advertise_ui && server_supports_ui(service.peer().peer_info().as_deref());
        let (poll_stop, poll_rx) = watch::channel(false);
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
            intentional_close: AtomicBool::new(false),
            identity_generation,
            supports_events,
            supports_ui,
            events_list_unavailable: AtomicBool::new(false),
            polling: AtomicBool::new(false),
            poll_stop,
        });
        lock(&self.inner.clients).insert(server_id.to_owned(), entry.clone());
        let transport = match entry.server.transport {
            Transport::Http { .. } => "http",
            Transport::Stdio { .. } => "stdio",
        };
        tracing::info!(
            server_id,
            name = %entry.server.name,
            transport,
            events = supports_events,
            "MCP hub connected"
        );
        if supports_events {
            tokio::spawn(poll_events(
                Arc::downgrade(&self.inner),
                server_id.to_owned(),
                entry.clone(),
                poll_rx,
            ));
        }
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
    let first_close = !entry.closed.swap(true, Ordering::SeqCst);
    let _ = entry.poll_stop.send(true);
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
    if first_close
        && entry.supports_events
        && !entry.events_list_unavailable.load(Ordering::SeqCst)
        && !entry.retiring.load(Ordering::SeqCst)
        && !entry.intentional_close.load(Ordering::SeqCst)
        && let Some(hook) = &inner.options.on_event_disconnect
    {
        hook(server_id);
    }
}

struct PollingGuard<'a>(&'a AtomicBool);

impl Drop for PollingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct EventCursorState {
    name: String,
    cursor: Option<String>,
    cursor_reset_retried: bool,
    next_at: Instant,
    backoff: Option<Duration>,
}

async fn poll_events(
    weak: Weak<HubInner>,
    server_id: String,
    entry: Arc<Connection>,
    mut stop: watch::Receiver<bool>,
) {
    let Some(inner) = weak.upgrade() else {
        return;
    };
    let Some(on_event) = inner.options.on_event.clone() else {
        return;
    };
    let min_interval = inner.options.min_poll_interval;
    let max_interval = inner.options.max_poll_interval.max(min_interval);
    let default_interval = inner
        .options
        .default_poll_interval
        .clamp(min_interval, max_interval);
    let event_names = inner.options.event_names.clone();
    drop(inner);

    let mut list_backoff = min_interval;
    let subscribed = loop {
        if *stop.borrow() || entry.closed.load(Ordering::SeqCst) {
            return;
        }
        let list_req =
            ClientRequest::CustomRequest(CustomRequest::new("events/list", Some(json!({}))));
        let listed = tokio::select! {
            _ = wait_stopped(&mut stop) => return,
            response = entry.peer.send_request(list_req) => response,
        };
        let Some(inner) = weak.upgrade() else {
            return;
        };
        match listed {
            Ok(ServerResult::CustomResult(CustomResult(value))) => {
                let matched = parse_pollable_events(&value, &event_names);
                if matched.is_empty() {
                    entry.events_list_unavailable.store(true, Ordering::SeqCst);
                    tracing::debug!(
                        server_id,
                        name = %entry.server.name,
                        "MCP server listed no matching pollable events"
                    );
                    return;
                }
                break matched;
            }
            Ok(_) => {
                entry.events_list_unavailable.store(true, Ordering::SeqCst);
                tracing::debug!(
                    server_id,
                    name = %entry.server.name,
                    "MCP events/list returned an unexpected result shape"
                );
                return;
            }
            Err(ServiceError::McpError(ref error)) if error.code.0 == -32601 => {
                entry.events_list_unavailable.store(true, Ordering::SeqCst);
                tracing::debug!(
                    server_id,
                    name = %entry.server.name,
                    "MCP server does not implement events/list; skipping event polling"
                );
                return;
            }
            Err(error) => {
                if entry.closed.load(Ordering::SeqCst) || transport_closed(&error) {
                    close(&inner, &server_id, &entry);
                    return;
                }
                tracing::warn!(
                    server_id,
                    name = %entry.server.name,
                    %error,
                    "MCP events/list failed; retrying"
                );
                drop(inner);
                tokio::select! {
                    _ = wait_stopped(&mut stop) => return,
                    _ = tokio::time::sleep(list_backoff) => {}
                }
                list_backoff = (list_backoff * 2).min(max_interval);
            }
        }
    };
    let Some(inner) = weak.upgrade() else {
        return;
    };
    entry.polling.store(true, Ordering::SeqCst);
    let _guard = PollingGuard(&entry.polling);

    let now = Instant::now();
    let mut states: Vec<EventCursorState> = subscribed
        .into_iter()
        .map(|name| {
            let key = (server_id.clone(), name.clone());
            let cursor = {
                let mut cursors = lock(&inner.cursors);
                match cursors.get(&key) {
                    Some((saved_gen, cursor)) if *saved_gen == entry.identity_generation => {
                        Some(cursor.clone())
                    }
                    Some(_) => {
                        cursors.remove(&key);
                        None
                    }
                    None => None,
                }
            };
            EventCursorState {
                name,
                cursor,
                cursor_reset_retried: false,
                next_at: now,
                backoff: None,
            }
        })
        .collect();
    drop(inner);

    while !states.is_empty() && !*stop.borrow() && !entry.closed.load(Ordering::SeqCst) {
        let Some((index, next_at)) = states
            .iter()
            .enumerate()
            .min_by_key(|(_, state)| state.next_at)
            .map(|(index, state)| (index, state.next_at))
        else {
            break;
        };
        let now = Instant::now();
        if next_at > now {
            tokio::select! {
                _ = wait_stopped(&mut stop) => break,
                _ = tokio::time::sleep(next_at - now) => {}
            }
        }
        if *stop.borrow() || entry.closed.load(Ordering::SeqCst) {
            break;
        }
        let Some(inner) = weak.upgrade() else {
            break;
        };
        let params = json!({
            "name": states[index].name,
            "cursor": states[index].cursor,
            "maxEvents": MAX_EVENTS_PER_POLL,
        });
        let request = ClientRequest::CustomRequest(CustomRequest::new("events/poll", Some(params)));
        let response = tokio::select! {
            _ = wait_stopped(&mut stop) => break,
            response = entry.peer.send_request(request) => response,
        };
        match response {
            Ok(ServerResult::CustomResult(CustomResult(value))) => {
                match serde_json::from_value::<PollResponse>(value) {
                    Ok(poll) => {
                        let state = &mut states[index];
                        state.backoff = None;
                        if poll.truncated {
                            tracing::warn!(
                                server_id,
                                name = %entry.server.name,
                                event = %state.name,
                                "MCP event cursor was truncated; resuming from server watermark"
                            );
                        }
                        let prev_cursor = state.cursor.clone();
                        let mut batch_failed = false;
                        for item in &poll.events {
                            if *stop.borrow() || entry.closed.load(Ordering::SeqCst) {
                                batch_failed = true;
                                break;
                            }
                            let event = ExternalEvent {
                                server_id: server_id.clone(),
                                server_name: entry.server.name.clone(),
                                event_id: item.event_id.clone(),
                                name: item.name.clone(),
                                timestamp: item.timestamp.clone(),
                                data: item.data.clone(),
                                cursor: item.cursor.clone(),
                            };
                            match on_event(event).await {
                                Ok(()) => {
                                    if let Some(cursor) = item.cursor.clone() {
                                        state.cursor = Some(cursor.clone());
                                        state.cursor_reset_retried = false;
                                        if !*stop.borrow()
                                            && !entry.intentional_close.load(Ordering::SeqCst)
                                            && inner.tokens.identity_generation(&server_id)
                                                == entry.identity_generation
                                        {
                                            lock(&inner.cursors).insert(
                                                (server_id.clone(), state.name.clone()),
                                                (entry.identity_generation, cursor),
                                            );
                                        }
                                    }
                                }
                                Err(error) => {
                                    tracing::warn!(
                                        server_id,
                                        name = %entry.server.name,
                                        event = %state.name,
                                        event_id = %item.event_id,
                                        %error,
                                        "delivering MCP event failed; will retry on next poll"
                                    );
                                    batch_failed = true;
                                    break;
                                }
                            }
                        }
                        if !batch_failed && let Some(cursor) = poll.cursor {
                            state.cursor = Some(cursor.clone());
                            state.cursor_reset_retried = false;
                            if !*stop.borrow()
                                && !entry.intentional_close.load(Ordering::SeqCst)
                                && inner.tokens.identity_generation(&server_id)
                                    == entry.identity_generation
                            {
                                lock(&inner.cursors).insert(
                                    (server_id.clone(), state.name.clone()),
                                    (entry.identity_generation, cursor),
                                );
                            }
                        }
                        let progressed = !poll.events.is_empty() || state.cursor != prev_cursor;
                        if !batch_failed && poll.has_more && progressed {
                            state.next_at = Instant::now();
                            tokio::task::yield_now().await;
                        } else {
                            let delay = poll
                                .next_poll_ms
                                .map(Duration::from_millis)
                                .unwrap_or(default_interval)
                                .clamp(min_interval, max_interval);
                            state.next_at = Instant::now() + delay;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            server_id,
                            name = %entry.server.name,
                            event = %states[index].name,
                            %error,
                            "MCP events/poll returned an unreadable response"
                        );
                        schedule_backoff(&mut states[index], min_interval, max_interval);
                    }
                }
            }
            Ok(_) => {
                tracing::warn!(
                    server_id,
                    name = %entry.server.name,
                    event = %states[index].name,
                    "MCP events/poll returned an unexpected result shape"
                );
                schedule_backoff(&mut states[index], min_interval, max_interval);
            }
            Err(ServiceError::McpError(ref error)) if error.code.0 == -32601 => {
                tracing::debug!(
                    server_id,
                    name = %entry.server.name,
                    event = %states[index].name,
                    "MCP server does not support events/poll; stopping poll"
                );
                states.remove(index);
            }
            Err(ServiceError::McpError(ref error))
                if error.code.0 == -32602
                    && states[index].cursor.is_some()
                    && !states[index].cursor_reset_retried =>
            {
                tracing::warn!(
                    server_id,
                    name = %entry.server.name,
                    event = %states[index].name,
                    "MCP server rejected saved event cursor; resetting to current watermark"
                );
                let state = &mut states[index];
                state.cursor = None;
                state.cursor_reset_retried = true;
                state.next_at = Instant::now();
                lock(&inner.cursors).remove(&(server_id.clone(), state.name.clone()));
            }
            Err(error) => {
                if entry.closed.load(Ordering::SeqCst) || transport_closed(&error) {
                    tracing::debug!(
                        server_id,
                        name = %entry.server.name,
                        %error,
                        "MCP events/poll transport closed"
                    );
                    close(&inner, &server_id, &entry);
                    break;
                }
                tracing::warn!(
                    server_id,
                    name = %entry.server.name,
                    event = %states[index].name,
                    %error,
                    "MCP events/poll failed"
                );
                schedule_backoff(&mut states[index], min_interval, max_interval);
            }
        }
    }
}

fn schedule_backoff(state: &mut EventCursorState, min_interval: Duration, max_interval: Duration) {
    let next = state
        .backoff
        .map_or(min_interval, |current| (current * 2).min(max_interval));
    state.backoff = Some(next);
    state.next_at = Instant::now() + next;
}

async fn wait_stopped(stop: &mut watch::Receiver<bool>) {
    if *stop.borrow() {
        return;
    }
    let _ = stop.wait_for(|stopped| *stopped).await;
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
        ui: ToolUiMeta::from_meta(tool.meta.as_ref()),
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
