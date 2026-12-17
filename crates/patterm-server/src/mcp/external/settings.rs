//! Settings → MCP servers: the list with sign-in state, edits, import,
//! Test, sign-in and tool permissions. The typed API calls these.

use std::collections::BTreeMap;

use axum::http::StatusCode;
use jiff::Timestamp;
use patterm_mcp_client::{ConnectOptions, Error, SignInStatus, Via, probe};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::mcp_servers::{
    McpCallbackPaste, McpImportResult, McpRedirect, McpServerDeleted, McpServerList, McpServerView,
    McpSignInPending, McpSignInStart, McpSignInState, McpSignInVia, McpSignedIn, McpTestResult,
    McpToolAnnotations, McpToolPermission, McpToolPermissions, McpToolPolicy, SaveMcpServer,
};

use super::import::{self, Sources};
use super::servers;
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::events::{self, DataChanged};
use crate::mcp::permissions::{self, PATTERM_SERVER};

/// A client error as the API shows it: an unknown server is a 404, the
/// rest are the person's to fix.
fn shown(error: Error) -> AppError {
    let status = match error {
        Error::UnknownServer(_) => StatusCode::NOT_FOUND,
        Error::Store(_) => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::UNPROCESSABLE_ENTITY,
    };
    AppError::http(status, error.to_string())
}

async fn changed(app: &App) -> AppResult<()> {
    crate::mcp::code_mode::refresh_execute_description(app).await?;
    events::dispatch(
        app,
        DataChanged {
            topics: vec![ChangeTopic::McpServers],
        },
    )
    .await;
    Ok(())
}

fn sign_in_state(status: SignInStatus) -> McpSignInState {
    McpSignInState {
        signed_in: status.signed_in,
        expires_at: status.expires_at.map(|ms| {
            Timestamp::from_millisecond(ms)
                .map_or_else(|_| crate::time::now_iso(), crate::time::iso)
        }),
        pending: status.pending.map(|pending| McpSignInPending {
            authorization_url: pending.authorization_url,
            redirect_uri: pending.redirect_uri,
            loopback: pending.loopback,
        }),
    }
}

async fn view(
    app: &App,
    row: &servers::Row,
    counts: &BTreeMap<String, u32>,
) -> AppResult<McpServerView> {
    let external = app.external.get()?;
    let sign_in = if row.signs_in() {
        Some(sign_in_state(
            external.oauth.status(&row.id).await.map_err(shown)?,
        ))
    } else {
        None
    };
    Ok(row.view(sign_in, counts.get(&row.id).copied().unwrap_or(0)))
}

pub async fn list(app: &App) -> AppResult<McpServerList> {
    let counts = permissions::policy_counts(&app.db).await?;
    let mut views = Vec::new();
    for row in servers::list(app).await? {
        views.push(view(app, &row, &counts).await?);
    }
    Ok(McpServerList {
        servers: views,
        patterm_override_count: counts.get(PATTERM_SERVER).copied().unwrap_or(0),
        // The server always has a public origin, as TS's server mode did.
        redirect: McpRedirect::Origin,
    })
}

pub async fn save(app: &App, input: SaveMcpServer) -> AppResult<McpServerView> {
    let external = app.external.get()?;
    // An edit can drop the server's credentials; doing it between token
    // writes keeps an old endpoint's refresh from landing afterwards.
    let (row, reset) = match input.id.clone() {
        Some(id) => {
            external
                .tokens
                .exclusive(&id, servers::save(app, input))
                .await?
        }
        None => servers::save(app, input).await?,
    };
    // A changed endpoint drops its credentials; drop a sign-in in progress
    // too.
    if reset || !row.signs_in() {
        external.oauth.cancel(&row.id);
    }
    if reset || !row.config().enabled {
        app.external.stop_server_events(&row.id);
    }
    external.hub.invalidate(&row.id);
    if row.config().enabled {
        app.external.sync_server(app, row.id.clone());
    }
    changed(app).await?;
    view(app, &row, &permissions::policy_counts(&app.db).await?).await
}

pub async fn delete(app: &App, id: &str) -> AppResult<McpServerDeleted> {
    let external = app.external.get()?;
    app.external.stop_server_events(id);
    external.oauth.cancel(id);
    external.hub.invalidate(id);
    let deleted = servers::delete(&app.db, id).await?;
    changed(app).await?;
    Ok(McpServerDeleted { deleted })
}

pub async fn import_all(app: &App) -> AppResult<McpImportResult> {
    let sources = Sources::current().ok_or_else(|| {
        AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "No home directory to import from",
        )
    })?;
    let result = import::import(app, &sources).await?;
    if !result.added.is_empty() {
        changed(app).await?;
    }
    Ok(result)
}

/// Connects on its own, enabled or not, and lists the tools. A pass on an
/// enabled server also refreshes the tools agents see, since a server
/// redeployed without `tools/list_changed` would otherwise keep its old
/// catalogue until the connection closes.
pub async fn test(app: &App, id: &str) -> AppResult<McpTestResult> {
    let external = app.external.get()?;
    let row = servers::get(app, id).await?;
    let config = row.config();
    let result = match probe(&config, &external.tokens, &ConnectOptions::default()).await {
        Ok(tools) => McpTestResult {
            ok: true,
            tools,
            error: None,
        },
        Err(error) => McpTestResult {
            ok: false,
            tools: Vec::new(),
            error: Some(error.to_string()),
        },
    };
    if result.ok && config.enabled {
        let hub = &external.hub;
        let current = hub
            .list_tools(&row.id, true)
            .await
            .is_ok_and(|listed| listed.iter().map(|tool| &tool.name).eq(result.tools.iter()));
        // A connection to an older process, such as a stdio server upgraded
        // on disk, still lists the old tools: reconnect.
        if !current {
            hub.retire(&row.id);
            if let Err(error) = hub.list_tools(&row.id, false).await {
                tracing::warn!(server = %row.id, %error, "could not refresh tools after a test");
            }
        }
        changed(app).await?;
    }
    Ok(result)
}

pub async fn start_sign_in(app: &App, id: &str, via: McpSignInVia) -> AppResult<McpSignInStart> {
    let external = app.external.get()?;
    let via = match via {
        McpSignInVia::Auto => Via::Auto,
        McpSignInVia::Loopback => Via::Loopback,
    };
    let started = external.oauth.start(id, via).await.map_err(shown)?;
    changed(app).await?;
    Ok(McpSignInStart {
        server_id: started.server_id,
        authorization_url: Some(started.authorization_url),
        redirect_uri: started.redirect_uri,
        loopback: started.loopback,
        signed_in: false,
    })
}

pub async fn cancel_sign_in(app: &App, id: &str) -> AppResult<()> {
    app.external.get()?.oauth.cancel(id);
    app.external.sync_server(app, id.to_owned());
    changed(app).await
}

pub async fn sign_out(app: &App, id: &str) -> AppResult<()> {
    let external = app.external.get()?;
    app.external.stop_server_events(id);
    external.hub.invalidate(id);
    external.oauth.sign_out(id).await.map_err(shown)?;
    changed(app).await
}

/// Finishes a sign-in from the address its redirect landed on.
pub async fn complete_sign_in(app: &App, url: &str) -> AppResult<McpSignedIn> {
    let external = app.external.get()?;
    let signed_in = external.oauth.complete(url).await.map_err(shown)?;
    external.hub.invalidate(&signed_in.server_id);
    Ok(McpSignedIn {
        server_id: signed_in.server_id,
        name: signed_in.name,
    })
}

/// A pasted address: completed when it's a Patterm sign-in's redirect.
pub async fn paste_callback(app: &App, url: &str) -> AppResult<McpCallbackPaste> {
    let external = app.external.get()?;
    if !external.oauth.matches(url) {
        return Ok(McpCallbackPaste {
            handled: false,
            name: None,
        });
    }
    let signed_in = complete_sign_in(app, url).await?;
    Ok(McpCallbackPaste {
        handled: true,
        name: Some(signed_in.name),
    })
}

/// An external tool's default: read-only tools that aren't destructive
/// run, the rest ask.
pub fn default_policy(annotations: Option<&patterm_mcp_client::ToolAnnotations>) -> McpToolPolicy {
    match annotations {
        Some(hints)
            if hints.read_only_hint == Some(true) && hints.destructive_hint != Some(true) =>
        {
            McpToolPolicy::Allow
        }
        _ => McpToolPolicy::Ask,
    }
}

fn entry(
    name: String,
    description: String,
    annotations: Option<McpToolAnnotations>,
    default_policy: McpToolPolicy,
    override_policy: Option<McpToolPolicy>,
) -> McpToolPermission {
    McpToolPermission {
        name,
        description,
        annotations,
        default_policy,
        override_policy,
        effective_policy: override_policy.unwrap_or(default_policy),
    }
}

/// A server's tools with their policies; `patterm` is Patterm's own.
pub async fn tool_permissions(
    app: &App,
    server_key: &str,
    refresh: bool,
) -> AppResult<McpToolPermissions> {
    let mut overrides = permissions::server_policies(&app.db, server_key).await?;
    if server_key == PATTERM_SERVER {
        let entries = app
            .mcp_tools
            .offered()
            .filter(|name| *name != "execute")
            .filter_map(|name| app.mcp_tools.get(name))
            .map(|tool| {
                let descriptor = tool.descriptor(None);
                let default = if descriptor.annotations.destructive_hint {
                    McpToolPolicy::Ask
                } else {
                    McpToolPolicy::Allow
                };
                entry(
                    tool.name.to_owned(),
                    descriptor.description.into_owned(),
                    Some(McpToolAnnotations {
                        read_only_hint: Some(descriptor.annotations.read_only_hint),
                        destructive_hint: Some(descriptor.annotations.destructive_hint),
                        idempotent_hint: None,
                        open_world_hint: None,
                    }),
                    default,
                    overrides.get(tool.name).copied(),
                )
            })
            .collect();
        return Ok(McpToolPermissions {
            server_key: PATTERM_SERVER.to_owned(),
            server_name: "Patterm".to_owned(),
            tools: entries,
            error: None,
        });
    }
    let external = app.external.get()?;
    let row = servers::get(app, server_key).await?;
    let mut error = None;
    let discovered = if row.config().enabled {
        match external.hub.list_tools(&row.id, refresh).await {
            Ok(tools) => Some(tools),
            Err(failure) => {
                error = Some(failure.to_string());
                external.hub.cached_tools(&row.id)
            }
        }
    } else {
        external.hub.cached_tools(&row.id)
    };
    let mut entries: BTreeMap<String, McpToolPermission> = BTreeMap::new();
    for tool in discovered.iter().flat_map(|tools| tools.iter()) {
        let annotations = tool.annotations.as_ref().map(|hints| McpToolAnnotations {
            read_only_hint: hints.read_only_hint,
            destructive_hint: hints.destructive_hint,
            idempotent_hint: hints.idempotent_hint,
            open_world_hint: hints.open_world_hint,
        });
        entries.insert(
            tool.name.clone(),
            entry(
                tool.name.clone(),
                tool.description.clone(),
                annotations,
                default_policy(tool.annotations.as_ref()),
                overrides.remove(&tool.name),
            ),
        );
    }
    // Saved rules for tools the server no longer lists stay visible, so
    // they can be cleared.
    for (name, policy) in overrides {
        entries.insert(
            name.clone(),
            entry(name, String::new(), None, McpToolPolicy::Ask, Some(policy)),
        );
    }
    // TS sorted with `localeCompare(…, 'en')`: letters before case.
    let mut tools: Vec<_> = entries.into_values().collect();
    tools.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(McpToolPermissions {
        server_key: row.id,
        server_name: row.name,
        tools,
        error,
    })
}

pub async fn set_tool_permission(
    app: &App,
    server_key: &str,
    tool_name: &str,
    policy: Option<McpToolPolicy>,
) -> AppResult<()> {
    if server_key != PATTERM_SERVER {
        servers::get(app, server_key).await?;
    }
    permissions::set_tool_policy(&app.db, server_key, tool_name, policy).await?;
    changed(app).await
}
