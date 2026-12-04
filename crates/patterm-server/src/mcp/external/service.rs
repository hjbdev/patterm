//! The external MCP service: one token coordinator shared by the hub, the
//! HTTP proxy and the helpers, sign-in, the hub of connections, and the
//! helper ops agents' harnesses use.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use laravel::context::Context;
use patterm_mcp_client::{
    ConnectOptions, Hub, HubOptions, OAuth, OAuthOptions, ServerConfig, ServerSource, Tokens,
    TokensOptions, Transport, client_metadata_url_from_env,
};
use patterm_protocol::changes::ChangeTopic;
use serde_json::{Value, json};

use super::credentials::SqliteCredentials;
use super::proxy::{self, Endpoint, McpHttpProxy, Upstream};
use super::servers;
use crate::events::DataChanged;
use crate::mcp::callers::Caller;
use crate::mcp::code_mode::CODE_MODE_HARNESSES;
use crate::mcp::refused;

/// The registry as the MCP client reads it, on every use, in the
/// application's context.
struct Registry(Context);

#[async_trait]
impl ServerSource for Registry {
    async fn server(&self, id: &str) -> Option<ServerConfig> {
        let id = id.to_owned();
        match self
            .0
            .clone()
            .scope(async move { servers::find(&id).await })
            .await
        {
            Ok(row) => row.map(|row| row.config()),
            Err(error) => {
                laravel::report(error);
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
}

/// Started once the application can reach its database; see [`start`].
#[derive(Clone, Default)]
pub struct External(Arc<OnceLock<Arc<Inner>>>);

impl External {
    pub fn get(&self) -> laravel::Result<Arc<Inner>> {
        self.0
            .get()
            .cloned()
            .ok_or_else(|| laravel::Error::msg("external MCP servers are still starting"))
    }

    pub async fn resolve() -> laravel::Result<Arc<Inner>> {
        laravel::resolve::<Self>().await?.get()
    }

    /// Builds the service in the application's context and starts the
    /// proxy. A proxy that can't start leaves Codex without HTTP servers,
    /// not the app without MCP.
    pub async fn start(&self, data_dir: &Path, public_origin: &str) -> laravel::Result<()> {
        let context = Context::current().ok_or_else(|| {
            laravel::Error::msg("external MCP starts in the application's context")
        })?;
        let source: Arc<dyn ServerSource> = Arc::new(Registry(context.clone()));
        let hub_slot: Arc<OnceLock<Hub>> = Arc::default();
        let changed_context = context.clone();
        let changed_hub = Arc::clone(&hub_slot);
        // A sign-in, refresh failure or sign-out: the hub reconnects with the
        // new credentials and Settings shows them.
        let on_changed = Arc::new(move |server_id: &str| {
            if let Some(hub) = changed_hub.get() {
                hub.invalidate(server_id);
            }
            announce(&changed_context);
        });
        let tokens = Tokens::with_options(
            Arc::new(SqliteCredentials(context.clone())),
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
                public_origin: Some(public_origin.to_owned()),
                client_metadata_url: client_metadata_url_from_env(metadata.as_deref()),
            },
        )
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
        let catalog_context = context.clone();
        let hub = Hub::new(
            source,
            tokens.clone(),
            HubOptions {
                connect: ConnectOptions::default(),
                on_catalog_changed: Some(Arc::new(move |_| announce(&catalog_context))),
                ..HubOptions::default()
            },
        );
        let _ = hub_slot.set(hub.clone());
        let upstream: Arc<dyn Upstream> = Arc::new(Helpers {
            tokens: tokens.clone(),
            context,
        });
        let proxy = match McpHttpProxy::start(&data_dir.join(proxy::STATE_FILE), upstream).await {
            Ok(proxy) => Some(proxy),
            Err(error) => {
                tracing::error!(%error, "the MCP HTTP proxy could not start; Codex gets no remote MCP servers");
                None
            }
        };
        crate::mcp::code_mode::refresh_execute_description().await?;
        let _ = self.0.set(Arc::new(Inner {
            tokens,
            oauth,
            hub,
            proxy,
        }));
        Ok(())
    }

    pub async fn stop(&self) {
        if let Some(inner) = self.0.get() {
            inner.oauth.dispose();
            inner.hub.dispose();
            if let Some(proxy) = &inner.proxy {
                proxy.stop().await;
            }
        }
    }
}

fn announce(context: &Context) {
    let context = context.clone();
    tokio::spawn(context.scope(async {
        let changed = DataChanged {
            topics: vec![ChangeTopic::McpServers],
        };
        if let Err(error) = changed.dispatch().await {
            laravel::report(error);
        }
    }));
}

/// Who asks for a server's credentials or command: an agent's helper, or
/// OpenCode's shared bridge.
pub enum HelperCaller<'a> {
    Agent(&'a str),
    OpenCodeBridge(&'a Value),
}

/// The harness of the agent behind a helper.
async fn harness(caller: &HelperCaller<'_>) -> laravel::Result<String> {
    match caller {
        HelperCaller::Agent(identity) => {
            Ok(Caller::resolve(identity).await?.harness.unwrap_or_default())
        }
        // The bridge serves OpenCode's sessions only, so its token is the
        // harness.
        HelperCaller::OpenCodeBridge(token) => {
            if crate::mcp::opencode::is_bridge(Some(token)).await? {
                Ok("opencode".to_owned())
            } else {
                Err(refused("OpenCode bridge is unavailable"))
            }
        }
    }
}

/// The server, when it's one this caller's harness was given natively:
/// enabled, and `direct` for harnesses that reach the rest through code
/// mode.
pub async fn delivered(
    server_id: &str,
    caller: &HelperCaller<'_>,
) -> laravel::Result<servers::Row> {
    let harness = harness(caller).await?;
    let row = servers::get(server_id).await?;
    let config = row.config();
    let code_mode = CODE_MODE_HARNESSES.contains(&harness.as_str());
    if !config.enabled || (code_mode && config.delivery != patterm_mcp_client::Delivery::Direct) {
        return Err(refused(format!(
            "{} is not enabled for this agent",
            row.name
        )));
    }
    Ok(row)
}

fn remote(row: &servers::Row) -> laravel::Result<String> {
    match row.config().transport {
        Transport::Http { url, .. } => Ok(url),
        Transport::Stdio { .. } => Err(refused(format!("{} is not a remote server", row.name))),
    }
}

async fn headers(
    tokens: &Tokens,
    server_id: &str,
    rejected: Option<&str>,
) -> laravel::Result<BTreeMap<String, String>> {
    tokens
        .headers(server_id, rejected.filter(|token| !token.is_empty()))
        .await
        .map_err(|error| refused(error.to_string()))
}

/// The URL and headers together, from one read of the server's settings.
async fn endpoint(
    tokens: &Tokens,
    server_id: &str,
    rejected: Option<&str>,
) -> laravel::Result<(String, BTreeMap<String, String>)> {
    tokens
        .endpoint(server_id, rejected.filter(|token| !token.is_empty()))
        .await
        .map_err(|error| refused(error.to_string()))
}

/// The socket's helper ops: `mcp-headers`, `mcp-proxy-headers`,
/// `mcp-endpoint` and `mcp-exec`.
pub async fn helper_op(
    op: &str,
    server_id: &str,
    rejected: Option<&str>,
    caller: HelperCaller<'_>,
) -> laravel::Result<Value> {
    let inner = External::resolve().await?;
    let row = delivered(server_id, &caller).await?;
    match op {
        "mcp-headers" => {
            Ok(json!({ "headers": headers(&inner.tokens, server_id, rejected).await? }))
        }
        "mcp-endpoint" => {
            remote(&row)?;
            let (url, headers) = endpoint(&inner.tokens, server_id, rejected).await?;
            Ok(json!({ "url": url, "headers": headers }))
        }
        "mcp-proxy-headers" => {
            let HelperCaller::Agent(identity) = caller else {
                return Err(refused("OpenCode's bridge does not use the MCP proxy"));
            };
            let proxy = inner
                .proxy
                .as_ref()
                .ok_or_else(|| refused("MCP proxy is unavailable"))?;
            let headers = proxy
                .proxy_headers(server_id, identity)
                .await
                .map_err(refused)?;
            Ok(json!({ "headers": headers }))
        }
        "mcp-exec" => match row.config().transport {
            Transport::Stdio { command, args, env } => {
                Ok(json!({ "command": command, "args": args, "env": env }))
            }
            Transport::Http { .. } => Err(refused(format!("{} is not a local server", row.name))),
        },
        other => Err(refused(format!("unknown MCP op {other}"))),
    }
}

/// The proxy's view of the registry and tokens.
struct Helpers {
    tokens: Tokens,
    context: Context,
}

#[async_trait]
impl Upstream for Helpers {
    async fn authorize(&self, server_id: &str, identity: &str) -> Result<(), String> {
        let (server_id, identity) = (server_id.to_owned(), identity.to_owned());
        self.context
            .clone()
            .scope(async move {
                let row = delivered(&server_id, &HelperCaller::Agent(&identity)).await?;
                remote(&row).map(drop)
            })
            .await
            .map_err(|error| error.to_string())
    }

    async fn endpoint(
        &self,
        server_id: &str,
        identity: &str,
        rejected: Option<&str>,
    ) -> Result<Endpoint, String> {
        let (server_id, identity) = (server_id.to_owned(), identity.to_owned());
        let rejected = rejected.map(str::to_owned);
        let tokens = self.tokens.clone();
        self.context
            .clone()
            .scope(async move {
                let row = delivered(&server_id, &HelperCaller::Agent(&identity)).await?;
                remote(&row)?;
                let (url, headers) = endpoint(&tokens, &server_id, rejected.as_deref()).await?;
                Ok::<_, laravel::Error>(Endpoint {
                    url,
                    headers: headers.into_iter().collect(),
                })
            })
            .await
            .map_err(|error| error.to_string())
    }
}
