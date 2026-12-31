//! The external MCP service: one token coordinator shared by the hub, the
//! HTTP proxy and the helpers, sign-in, the hub of connections, and the
//! helper ops agents' harnesses use.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use async_trait::async_trait;
use patterm_mcp_client::{
    ConnectOptions, ExternalEvent, Hub, HubOptions, ISSUE_MENTIONED_EVENT, OAuth, OAuthOptions,
    ServerConfig, ServerSource, Tokens, TokensOptions, Transport, client_metadata_url_from_env,
};
use patterm_protocol::changes::ChangeTopic;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::credentials::SqliteCredentials;
use super::proxy::{self, Endpoint, McpHttpProxy, Upstream};
use super::servers;
use crate::app::{App, AppState};
use crate::error::{AppError, AppResult};
use crate::events::{self, DataChanged};
use crate::mcp::callers::Caller;
use crate::mcp::code_mode::CODE_MODE_HARNESSES;
use crate::util::lock;

const RECONNECT_MIN: Duration = Duration::from_secs(2);
const RECONNECT_MAX: Duration = Duration::from_secs(60);

/// The registry as the MCP client reads it, on every use.
struct Registry(Weak<AppState>);

#[async_trait]
impl ServerSource for Registry {
    async fn server(&self, id: &str) -> Option<ServerConfig> {
        let app = self.0.upgrade()?;
        match servers::find(&app, id).await {
            Ok(row) => row.map(|row| row.config()),
            Err(error) => {
                tracing::error!(%error, server_id = id, "reading an external MCP server failed");
                None
            }
        }
    }
}

pub struct Inner {
    pub tokens: Tokens,
    pub oauth: OAuth,
    pub hub: Hub,
    pub proxy: Option<McpHttpProxy>,
    stopping: AtomicBool,
    watchers: Mutex<HashMap<String, watch::Sender<bool>>>,
    seen_identities: Mutex<HashMap<String, u64>>,
}

impl Inner {
    fn replace_watcher(&self, server_id: &str) -> Option<watch::Receiver<bool>> {
        if self.stopping.load(Ordering::SeqCst) {
            return None;
        }
        let (tx, rx) = watch::channel(false);
        let previous = lock(&self.watchers).insert(server_id.to_owned(), tx);
        if let Some(previous) = previous {
            let _ = previous.send(true);
        }
        if self.stopping.load(Ordering::SeqCst) {
            if let Some(current) = lock(&self.watchers).remove(server_id) {
                let _ = current.send(true);
            }
            return None;
        }
        Some(rx)
    }

    fn has_active_watcher(&self, server_id: &str) -> bool {
        lock(&self.watchers)
            .get(server_id)
            .is_some_and(|tx| !tx.is_closed())
    }

    fn cancel_watcher(&self, server_id: &str) {
        if let Some(previous) = lock(&self.watchers).remove(server_id) {
            let _ = previous.send(true);
        }
    }
}

/// Started once the application can reach its database; see [`start`].
#[derive(Clone, Default)]
pub struct External(Arc<OnceLock<Arc<Inner>>>);

impl External {
    pub fn get(&self) -> AppResult<Arc<Inner>> {
        self.0
            .get()
            .cloned()
            .ok_or_else(|| AppError::msg("external MCP servers are still starting"))
    }

    /// Builds the service with weak back-references to `app` and starts the
    /// proxy. A proxy that can't start leaves Codex without HTTP servers,
    /// not the app without MCP.
    pub async fn start(&self, app: &App) -> AppResult<()> {
        let source: Arc<dyn ServerSource> = Arc::new(Registry(Arc::downgrade(app)));
        let hub_slot: Arc<OnceLock<Hub>> = Arc::default();
        let changed_app = Arc::downgrade(app);
        let changed_hub = Arc::clone(&hub_slot);
        // A sign-in, refresh failure or sign-out: the hub reconnects with the
        // new credentials and Settings shows them. Event cursors stay intact
        // across transient refresh failures and clear automatically via
        // `Tokens::identity_generation` when the credential identity changes.
        let on_changed = Arc::new(move |server_id: &str| {
            if let Some(hub) = changed_hub.get() {
                hub.invalidate(server_id);
            }
            if let Some(app) = changed_app.upgrade() {
                app.external.on_credentials_changed(&app, server_id);
            }
            announce(changed_app.clone());
        });
        let tokens = Tokens::with_options(
            Arc::new(SqliteCredentials {
                db: app.db.clone(),
                vault: app.secrets.vault(),
            }),
            Arc::clone(&source),
            TokensOptions {
                on_changed: Some(on_changed),
                clock: None,
            },
        );
        let metadata = std::env::var("PATTERM_MCP_OAUTH_CLIENT_METADATA_URL").ok();
        let oauth = OAuth::new(
            &tokens,
            OAuthOptions {
                public_origin: Some(app.config.public_origin.clone()),
                client_metadata_url: client_metadata_url_from_env(metadata.as_deref()),
            },
        )
        .map_err(|error| AppError::msg(error.to_string()))?;
        let catalog_app = Arc::downgrade(app);
        let event_app = Arc::downgrade(app);
        let disconnect_app = Arc::downgrade(app);
        let hub = Hub::new(
            source,
            tokens.clone(),
            HubOptions {
                connect: ConnectOptions::default(),
                on_catalog_changed: Some(Arc::new(move |_| announce(catalog_app.clone()))),
                on_event: Some(Arc::new(move |event: ExternalEvent| {
                    let weak = event_app.clone();
                    Box::pin(async move {
                        let Some(app) = weak.upgrade() else {
                            return Ok(());
                        };
                        app.bots_relay
                            .deliver_mcp_event(&app, &event)
                            .await
                            .map(drop)
                            .map_err(|error| error.to_string())
                    })
                })),
                event_names: vec![ISSUE_MENTIONED_EVENT.to_owned()],
                on_event_disconnect: Some(Arc::new(move |server_id: &str| {
                    if let Some(app) = disconnect_app.upgrade() {
                        app.external.schedule_reconnect(&app, server_id.to_owned());
                    }
                })),
                advertise_ui: true,
                ..HubOptions::default()
            },
        );
        let _ = hub_slot.set(hub.clone());
        let upstream: Arc<dyn Upstream> = Arc::new(Helpers {
            tokens: tokens.clone(),
            app: Arc::downgrade(app),
        });
        let proxy = match McpHttpProxy::start(
            &app.config.data_dir.join(proxy::STATE_FILE),
            upstream,
        )
        .await
        {
            Ok(proxy) => Some(proxy),
            Err(error) => {
                tracing::error!(%error, "the MCP HTTP proxy could not start; Codex gets no remote MCP servers");
                None
            }
        };
        crate::mcp::code_mode::refresh_execute_description(app).await?;
        let _ = self.0.set(Arc::new(Inner {
            tokens,
            oauth,
            hub,
            proxy,
            stopping: AtomicBool::new(false),
            watchers: Mutex::default(),
            seen_identities: Mutex::default(),
        }));
        Ok(())
    }

    /// Connects enabled HTTP MCP servers that are ready to authenticate so
    /// servers advertising `io.modelcontextprotocol/events` negotiate the
    /// extension and begin polling without waiting for a tool call.
    pub fn start_event_subscriptions(&self, app: &App) {
        let Ok(inner) = self.get() else {
            return;
        };
        if inner.stopping.load(Ordering::SeqCst) {
            return;
        }
        let app = app.clone();
        tokio::spawn(async move {
            let Ok(rows) = servers::list(&app).await else {
                return;
            };
            for row in rows {
                if row.config().enabled && matches!(row.config().transport, Transport::Http { .. })
                {
                    app.external.sync_server(&app, row.id);
                }
            }
        });
    }

    /// Cancels any existing watcher for `server_id` and connects in the
    /// background if the server is an enabled HTTP server ready to authenticate.
    /// Retries with exponential backoff if the server is temporarily unreachable.
    pub fn sync_server(&self, app: &App, server_id: String) {
        self.watch_server(app, server_id, Duration::ZERO);
    }

    /// Stops any reconnect loop and clears saved event cursors for `server_id`.
    pub fn stop_server_events(&self, server_id: &str) {
        if let Ok(inner) = self.get() {
            inner.cancel_watcher(server_id);
            inner.hub.clear_cursors(server_id);
        }
    }

    fn on_credentials_changed(&self, app: &App, server_id: &str) {
        let Ok(inner) = self.get() else {
            return;
        };
        let current = inner.tokens.identity_generation(server_id);
        let changed = {
            let mut seen = lock(&inner.seen_identities);
            let previous = seen.insert(server_id.to_owned(), current).unwrap_or(0);
            current != previous
        };
        if changed {
            self.sync_server(app, server_id.to_owned());
        } else if !inner.has_active_watcher(server_id) {
            self.schedule_reconnect(app, server_id.to_owned());
        }
    }

    fn schedule_reconnect(&self, app: &App, server_id: String) {
        self.watch_server(app, server_id, RECONNECT_MIN);
    }

    fn watch_server(&self, app: &App, server_id: String, initial_delay: Duration) {
        let Ok(inner) = self.get() else {
            return;
        };
        let Some(mut stop) = inner.replace_watcher(&server_id) else {
            return;
        };
        let app = app.clone();
        tokio::spawn(async move {
            let mut delay = initial_delay;
            while !*stop.borrow() && !inner.stopping.load(Ordering::SeqCst) {
                if !delay.is_zero() {
                    tokio::select! {
                        _ = stop.wait_for(|stopped| *stopped) => break,
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
                if *stop.borrow() || inner.stopping.load(Ordering::SeqCst) {
                    break;
                }
                let Some(signs_in) = server_ready_for_events(&app, &inner, &server_id).await else {
                    break;
                };
                if *stop.borrow() || inner.stopping.load(Ordering::SeqCst) {
                    break;
                }
                match inner.hub.connect_server(&server_id).await {
                    Ok(_) => break,
                    Err(error) => {
                        let detail = error.to_string();
                        if !signs_in && is_auth_refusal(&detail) {
                            tracing::debug!(
                                server_id,
                                %error,
                                "stopping background MCP connect after static auth refusal"
                            );
                            break;
                        }
                        let next = if delay.is_zero() {
                            RECONNECT_MIN
                        } else {
                            (delay * 2).min(RECONNECT_MAX)
                        };
                        tracing::debug!(
                            server_id,
                            %error,
                            retry_secs = next.as_secs(),
                            "background external MCP connect for events failed; retrying"
                        );
                        delay = next;
                    }
                }
            }
        });
    }

    pub async fn stop(&self) {
        if let Some(inner) = self.0.get() {
            inner.stopping.store(true, Ordering::SeqCst);
            let watchers: Vec<_> = lock(&inner.watchers).drain().collect();
            for (_, stop) in watchers {
                let _ = stop.send(true);
            }
            inner.oauth.dispose();
            inner.hub.dispose();
            if let Some(proxy) = &inner.proxy {
                proxy.stop().await;
            }
        }
    }
}

/// Returns `Some(signs_in)` when `server_id` is an enabled HTTP server ready to
/// authenticate in the background, or `None` if background connection should stop.
async fn server_ready_for_events(app: &App, inner: &Inner, server_id: &str) -> Option<bool> {
    let Ok(Some(row)) = servers::find(app, server_id).await else {
        return None;
    };
    let config = row.config();
    if !config.enabled || !matches!(config.transport, Transport::Http { .. }) {
        return None;
    }
    if row.signs_in() {
        match inner.oauth.status(&row.id).await {
            Ok(status) if status.signed_in && status.pending.is_none() => Some(true),
            _ => None,
        }
    } else {
        Some(false)
    }
}

fn is_auth_refusal(message: &str) -> bool {
    message.contains("needs a sign-in")
        || message.contains("HTTP 401")
        || message.contains("HTTP 403")
}

fn announce(app: Weak<AppState>) {
    tokio::spawn(async move {
        if let Some(app) = app.upgrade() {
            events::dispatch(
                &app,
                DataChanged {
                    topics: vec![ChangeTopic::McpServers],
                },
            )
            .await;
        }
    });
}

/// Who asks for a server's credentials or command: an agent's helper, or
/// OpenCode's shared bridge.
pub enum HelperCaller<'a> {
    Agent(&'a str),
    OpenCodeBridge(&'a Value),
}

/// The harness of the agent behind a helper.
async fn harness(app: &App, caller: &HelperCaller<'_>) -> AppResult<String> {
    match caller {
        HelperCaller::Agent(identity) => Ok(Caller::resolve(&app.db, identity)
            .await?
            .harness
            .unwrap_or_default()),
        // The bridge serves OpenCode's sessions only, so its token is the
        // harness.
        HelperCaller::OpenCodeBridge(token) => {
            if crate::mcp::opencode::is_bridge(&app.config, Some(token)) {
                Ok("opencode".to_owned())
            } else {
                Err(AppError::refused("OpenCode bridge is unavailable"))
            }
        }
    }
}

/// The server, when it's one this caller's harness was given natively:
/// enabled, and `direct` for harnesses that reach the rest through code
/// mode.
pub async fn delivered(
    app: &App,
    server_id: &str,
    caller: &HelperCaller<'_>,
) -> AppResult<servers::Row> {
    let harness = harness(app, caller).await?;
    let row = servers::get(app, server_id).await?;
    let config = row.config();
    let code_mode = CODE_MODE_HARNESSES.contains(&harness.as_str());
    if !config.enabled || (code_mode && config.delivery != patterm_mcp_client::Delivery::Direct) {
        return Err(AppError::refused(format!(
            "{} is not enabled for this agent",
            row.name
        )));
    }
    Ok(row)
}

fn remote(row: &servers::Row) -> AppResult<String> {
    match row.config().transport {
        Transport::Http { url, .. } => Ok(url),
        Transport::Stdio { .. } => Err(AppError::refused(format!(
            "{} is not a remote server",
            row.name
        ))),
    }
}

/// The URL and headers of the row [`delivered`] authorised, failing if its
/// settings change before they're built.
async fn endpoint(
    tokens: &Tokens,
    row: &servers::Row,
    rejected: Option<&str>,
) -> AppResult<(String, BTreeMap<String, String>)> {
    tokens
        .endpoint(&row.config(), rejected.filter(|token| !token.is_empty()))
        .await
        .map_err(|error| match error {
            // Patterm's own fault, which says nothing about the server.
            patterm_mcp_client::Error::Store(_) => AppError::internal(error),
            _ => AppError::refused(error.to_string()),
        })
}

/// The socket's helper ops: `mcp-headers`, `mcp-proxy-headers`,
/// `mcp-endpoint` and `mcp-exec`.
pub async fn helper_op(
    app: &App,
    op: &str,
    server_id: &str,
    rejected: Option<&str>,
    caller: HelperCaller<'_>,
) -> AppResult<Value> {
    let inner = app.external.get()?;
    let row = delivered(app, server_id, &caller).await?;
    match op {
        "mcp-headers" => {
            let (_, headers) = endpoint(&inner.tokens, &row, rejected).await?;
            Ok(json!({ "headers": headers }))
        }
        "mcp-endpoint" => {
            remote(&row)?;
            let (url, headers) = endpoint(&inner.tokens, &row, rejected).await?;
            Ok(json!({ "url": url, "headers": headers }))
        }
        "mcp-proxy-headers" => {
            let HelperCaller::Agent(identity) = caller else {
                return Err(AppError::refused(
                    "OpenCode's bridge does not use the MCP proxy",
                ));
            };
            let proxy = inner
                .proxy
                .as_ref()
                .ok_or_else(|| AppError::refused("MCP proxy is unavailable"))?;
            let headers = proxy
                .proxy_headers(server_id, identity)
                .await
                .map_err(AppError::refused)?;
            Ok(json!({ "headers": headers }))
        }
        "mcp-exec" => match row.config().transport {
            Transport::Stdio { command, args, env } => {
                Ok(json!({ "command": command, "args": args, "env": env }))
            }
            Transport::Http { .. } => Err(AppError::refused(format!(
                "{} is not a local server",
                row.name
            ))),
        },
        other => Err(AppError::refused(format!("unknown MCP op {other}"))),
    }
}

/// The proxy's view of the registry and tokens.
struct Helpers {
    tokens: Tokens,
    app: Weak<AppState>,
}

#[async_trait]
impl Upstream for Helpers {
    async fn authorize(&self, server_id: &str, identity: &str) -> Result<(), String> {
        let app = self
            .app
            .upgrade()
            .ok_or_else(|| "Patterm is stopping".to_owned())?;
        let row = delivered(&app, server_id, &HelperCaller::Agent(identity))
            .await
            .map_err(|error| error.to_string())?;
        remote(&row).map(drop).map_err(|error| error.to_string())
    }

    async fn endpoint(
        &self,
        server_id: &str,
        identity: &str,
        rejected: Option<&str>,
    ) -> Result<Endpoint, String> {
        let app = self
            .app
            .upgrade()
            .ok_or_else(|| "Patterm is stopping".to_owned())?;
        let row = delivered(&app, server_id, &HelperCaller::Agent(identity))
            .await
            .map_err(|error| error.to_string())?;
        remote(&row).map_err(|error| error.to_string())?;
        let (url, headers) = endpoint(&self.tokens, &row, rejected)
            .await
            .map_err(|error| error.to_string())?;
        Ok(Endpoint {
            url,
            headers: headers.into_iter().collect(),
        })
    }
}
