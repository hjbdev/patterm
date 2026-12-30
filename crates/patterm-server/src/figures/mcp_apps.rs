//! Sandboxed HTML MCP Apps (`io.modelcontextprotocol/ui`, `2026-01-26`)
//! folded into Patterm Figures.
//!
//! Each captured app snapshot is stored content-addressed in `mcp_app_figures`
//! alongside its originating `server_id`, tool inputs/results, HTML resource,
//! and declared CSP/permission metadata. Interactive `tools/call` and
//! `resources/read` requests from the sandboxed view are strictly pinned to
//! that originating server and checked against Patterm's MCP tool policies.

use axum::http::StatusCode;
use patterm_mcp_client::{
    Delivery, ExternalTool, Hub, MAX_APP_RESOURCE_BYTES, RawCallResult, ResourceCsp,
    ResourcePermissions,
};
use patterm_protocol::figures::{
    McpAppCsp, McpAppPermissions, McpAppResourceReadRequest, McpAppResourceReadResponse,
    McpAppToolCallRequest, McpAppToolCallResponse, StoredMcpAppFigure,
};
use patterm_protocol::mcp_servers::McpToolPolicy;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use url::Url;

use super::{is_sha256, js_json};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mcp::code_mode;
use crate::mcp::external::servers;

/// Context of an external MCP tool call that binds a `ui://` resource.
pub struct CaptureInput<'a> {
    pub server_id: &'a str,
    pub server_name: &'a str,
    pub tool: &'a ExternalTool,
    pub resource_uri: &'a str,
    pub tool_input: &'a Map<String, Value>,
    pub raw_result: &'a RawCallResult,
}

/// Deterministic digest of an MCP server's endpoint, transport, auth, and
/// delivery configuration. Editing the server's URL, command, args, env,
/// headers, auth, or delivery changes this revision so older app snapshots
/// cannot follow the edited server into a different endpoint.
fn server_config_revision(row: &servers::Row) -> String {
    let body = json!({
        "transport": row.transport,
        "command": row.command,
        "args": row.args,
        "env": row.env,
        "url": row.url,
        "headers": row.headers,
        "auth": row.auth,
        "oauthClientId": row.oauth_client_id,
        "oauthClientSecret": row.oauth_client_secret,
        "oauthScopes": row.oauth_scopes,
        "delivery": row.delivery,
    });
    hex::encode(Sha256::digest(js_json(&body)))
}

/// Fetches the tool's `ui://` HTML resource, stores an immutable snapshot in
/// `mcp_app_figures`, and returns `(figure_id, sha256)`.
pub async fn capture(app: &App, hub: &Hub, input: CaptureInput<'_>) -> AppResult<(String, String)> {
    let server = servers::get(app, input.server_id).await?;
    let config = server.config();
    if !config.enabled || config.delivery != Delivery::Codemode {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            format!("MCP server {} is not enabled for code mode", server.name),
        ));
    }
    let server_revision = server_config_revision(&server);
    let resource = hub
        .read_ui_resource(input.server_id, input.resource_uri)
        .await
        .map_err(|error| AppError::refused(error.to_string()))?;

    let csp = convert_csp(resource.meta.csp);
    let permissions = convert_permissions(resource.meta.permissions);
    let title = format!("{}: {}", input.server_name, input.tool.name);
    let tool_input = Value::Object(input.tool_input.clone());
    let tool_result = input.raw_result.to_value();

    // Hash the deterministic snapshot fields (excluding created_at) so identical
    // captures deduplicate cleanly by sha256.
    let hash_body = json!({
        "serverId": input.server_id,
        "serverRevision": server_revision,
        "serverName": input.server_name,
        "toolName": input.tool.name,
        "toolDescription": input.tool.description,
        "title": title,
        "resourceUri": resource.uri,
        "toolInput": tool_input,
        "toolResult": tool_result,
        "html": resource.html,
        "csp": csp,
        "permissions": permissions,
        "prefersBorder": resource.meta.prefers_border,
    });
    let sha256 = hex::encode(Sha256::digest(js_json(&hash_body)));
    let created_at = crate::time::now_iso();

    let stored = StoredMcpAppFigure {
        sha256: sha256.clone(),
        server_id: input.server_id.to_owned(),
        server_revision: Some(server_revision),
        server_name: input.server_name.to_owned(),
        tool_name: input.tool.name.clone(),
        tool_description: input.tool.description.clone(),
        title,
        resource_uri: resource.uri,
        tool_input,
        tool_result,
        html: resource.html,
        csp,
        permissions,
        prefers_border: resource.meta.prefers_border,
        created_at: created_at.clone(),
    };
    let payload = serde_json::to_string(&stored)?;
    sqlx::query(
        "insert or ignore into mcp_app_figures (sha256, payload_json, created_at) values (?, ?, ?)",
    )
    .bind(&sha256)
    .bind(&payload)
    .bind(&created_at)
    .execute(app.db.write())
    .await?;

    let id = format!("app_{}", hex::encode(rand::random::<[u8; 3]>()));
    Ok((id, sha256))
}

/// Loads a stored MCP App figure snapshot by its content hash.
pub async fn stored(db: &Database, sha256: &str) -> AppResult<Option<StoredMcpAppFigure>> {
    if !is_sha256(sha256) {
        return Ok(None);
    }
    let payload: Option<String> =
        sqlx::query_scalar("select payload_json from mcp_app_figures where sha256 = ?")
            .bind(sha256)
            .fetch_optional(db.read())
            .await?;
    Ok(payload.and_then(|json| serde_json::from_str::<StoredMcpAppFigure>(&json).ok()))
}

/// Resolves a stored app's originating MCP server and verifies it is still
/// enabled for code mode at the exact configuration revision captured with the
/// snapshot. Stale snapshots remain readable via `GET /api/mcp-apps/{sha256}`
/// with their live bridge disabled.
async fn require_live_server(app: &App, figure: &StoredMcpAppFigure) -> AppResult<servers::Row> {
    let server = servers::get(app, &figure.server_id).await.map_err(|_| {
        AppError::http(
            StatusCode::FORBIDDEN,
            format!("MCP server {} is no longer configured", figure.server_name),
        )
    })?;
    let config = server.config();
    if !config.enabled {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            format!("MCP server {} is disabled", server.name),
        ));
    }
    if config.delivery != Delivery::Codemode {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            format!(
                "MCP server {} is no longer configured for code mode",
                server.name
            ),
        ));
    }
    let current_revision = server_config_revision(&server);
    if figure.server_revision.as_deref() != Some(current_revision.as_str()) {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            format!(
                "MCP server {} configuration changed since this app was captured; re-run the tool to use the updated server.",
                server.name
            ),
        ));
    }
    Ok(server)
}

/// Executes a tool call initiated by an MCP App view (`tools/call`).
///
/// Security invariants:
/// 1. Strictly pinned to the stored app's originating `server_id` and captured
///    server configuration revision.
/// 2. Server must still exist, be enabled, and use code-mode delivery.
/// 3. Target tool's `_meta.ui.visibility` must permit `"app"` callers.
/// 4. Patterm's owner `McpToolPolicy` is enforced (`Deny` refused, `Ask`
///    requires explicit host confirmation via `confirmed: true`).
pub async fn call_app_tool(
    app: &App,
    sha256: &str,
    request: McpAppToolCallRequest,
) -> AppResult<McpAppToolCallResponse> {
    if !super::enabled(&app.db).await? {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            "Figures are turned off in Patterm settings.",
        ));
    }
    let figure = stored(&app.db, sha256).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            "This MCP App is not saved on this host",
        )
    })?;
    let tool_name = request.name.trim();
    if tool_name.is_empty() || tool_name.len() > 256 {
        return Err(AppError::refused("Tool name must be 1 to 256 characters"));
    }
    let server = require_live_server(app, &figure).await?;
    let hub = app.external.get()?.hub.clone();
    let prepared = hub
        .prepare_call(&server.id, tool_name)
        .await
        .map_err(|error| AppError::refused(error.to_string()))?;
    let Some(descriptor) = prepared.tool else {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            format!("Unknown tool {tool_name} on MCP server {}", server.name),
        ));
    };
    if descriptor
        .ui
        .as_ref()
        .is_some_and(|ui| !ui.visible_to_app())
    {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            format!(
                "Tool {}.{} is not permitted to be called from an MCP App.",
                server.name, tool_name
            ),
        ));
    }
    let policy = code_mode::external_policy(&app.db, &server.id, &descriptor).await?;
    match policy {
        McpToolPolicy::Deny => {
            return Err(AppError::http(
                StatusCode::FORBIDDEN,
                format!(
                    "Tool {}.{} is blocked by your MCP tool permission settings.",
                    server.name, tool_name
                ),
            ));
        }
        McpToolPolicy::Ask if !request.confirmed => {
            let hints = descriptor.annotations.as_ref();
            let hint = if hints.and_then(|h| h.destructive_hint) == Some(true) {
                format!("Destructive tool on {}", server.name)
            } else if hints.and_then(|h| h.read_only_hint) == Some(false) {
                format!("Write tool on {}", server.name)
            } else {
                format!("Tool on {}", server.name)
            };
            return Ok(McpAppToolCallResponse::ConfirmationRequired {
                server_name: server.name,
                tool_name: descriptor.name,
                description: descriptor.description,
                hint,
                arguments: Value::Object(request.arguments),
            });
        }
        McpToolPolicy::Allow | McpToolPolicy::Ask => {}
    }
    let raw = hub
        .dispatch_call_raw(&prepared.connection, tool_name, request.arguments)
        .await
        .map_err(|error| AppError::refused(error.to_string()))?;
    Ok(McpAppToolCallResponse::Ok {
        result: raw.to_value(),
    })
}

/// Reads an MCP resource initiated by an MCP App view (`resources/read`),
/// strictly pinned to the stored app's originating `server_id`.
pub async fn read_app_resource(
    app: &App,
    sha256: &str,
    request: McpAppResourceReadRequest,
) -> AppResult<McpAppResourceReadResponse> {
    if !super::enabled(&app.db).await? {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            "Figures are turned off in Patterm settings.",
        ));
    }
    let figure = stored(&app.db, sha256).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            "This MCP App is not saved on this host",
        )
    })?;
    let uri = request.uri.trim();
    if uri.is_empty() || uri.len() > 2048 || uri.chars().any(char::is_whitespace) {
        return Err(AppError::refused("Invalid resource URI"));
    }
    let server = require_live_server(app, &figure).await?;
    let hub = app.external.get()?.hub.clone();
    let contents = hub
        .read_resource(&server.id, uri)
        .await
        .map_err(|error| AppError::refused(error.to_string()))?;
    let mut values = Vec::with_capacity(contents.len());
    let mut total_bytes = 0usize;
    for item in contents {
        let value = serde_json::to_value(item)?;
        total_bytes = total_bytes.saturating_add(serde_json::to_string(&value)?.len());
        if total_bytes > MAX_APP_RESOURCE_BYTES {
            return Err(AppError::refused(
                "MCP resource exceeds the maximum size allowed for apps",
            ));
        }
        values.push(value);
    }
    Ok(McpAppResourceReadResponse { contents: values })
}

/// Builds the strict HTTP `Content-Security-Policy` header enforced on the
/// `/mcp-app-frame/{sha256}` sandbox proxy and its inherited `srcdoc` guest view.
///
/// Guarantees:
/// - `sandbox allow-scripts allow-forms` (opaque `null` origin; NEVER `allow-same-origin`)
/// - `default-src 'none'` baseline
/// - Every declared domain is validated against CSP injection, insecure schemes,
///   bare wildcards, and Patterm's own configured origins.
pub fn build_csp_header(csp: &McpAppCsp, blocked_origins: &[String]) -> String {
    let connect = sanitize_domains(&csp.connect_domains, true, blocked_origins);
    let resources = sanitize_domains(&csp.resource_domains, false, blocked_origins);
    let frames = sanitize_domains(&csp.frame_domains, false, blocked_origins);
    let base_uris = sanitize_domains(&csp.base_uri_domains, false, blocked_origins);

    let with_resources = |base: &str| {
        if resources.is_empty() {
            base.to_owned()
        } else {
            format!("{base} {}", resources.join(" "))
        }
    };
    let connect_src = if connect.is_empty() {
        "'none'".to_owned()
    } else {
        connect.join(" ")
    };
    let frame_src = if frames.is_empty() {
        "'none'".to_owned()
    } else {
        frames.join(" ")
    };
    let base_uri = if base_uris.is_empty() {
        "'none'".to_owned()
    } else {
        base_uris.join(" ")
    };

    format!(
        "sandbox allow-scripts allow-forms; \
         default-src 'none'; \
         script-src {}; \
         style-src {}; \
         img-src {}; \
         font-src {}; \
         media-src {}; \
         connect-src {}; \
         frame-src {}; \
         base-uri {}; \
         object-src 'none'; \
         form-action 'none'; \
         frame-ancestors 'self'",
        with_resources("'unsafe-inline'"),
        with_resources("'unsafe-inline'"),
        with_resources("data: blob:"),
        with_resources("data:"),
        with_resources("data: blob:"),
        connect_src,
        frame_src,
        base_uri,
    )
}

/// Builds the iframe `allow` Permissions-Policy attribute from declared app permissions.
pub fn build_permissions_allow_attr(permissions: &McpAppPermissions) -> String {
    let mut parts = Vec::new();
    if permissions.camera {
        parts.push("camera");
    }
    if permissions.microphone {
        parts.push("microphone");
    }
    if permissions.geolocation {
        parts.push("geolocation");
    }
    if permissions.clipboard_write {
        parts.push("clipboard-write");
    }
    parts.join("; ")
}

fn sanitize_domains(
    raw: &[String],
    allow_websocket: bool,
    blocked_origins: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    for entry in raw {
        if let Some(clean) = sanitize_csp_source(entry, allow_websocket, blocked_origins)
            && !out.contains(&clean)
        {
            out.push(clean);
        }
    }
    out
}

/// Validates and normalizes one CSP origin/wildcard source expression.
/// Only `https://` (and `wss://` when `allow_websocket`) origins or subdomain
/// wildcards (`https://*.example.com`) are permitted; anything matching
/// `blocked_origins` (Patterm's own hosts) or containing CSP delimiters is dropped.
fn sanitize_csp_source(
    raw: &str,
    allow_websocket: bool,
    blocked_origins: &[String],
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 253 {
        return None;
    }
    if trimmed.bytes().any(|b| {
        b <= 0x20
            || b >= 0x7f
            || matches!(b, b';' | b',' | b'\'' | b'"' | b'\\' | b'`' | b'<' | b'>')
    }) {
        return None;
    }
    let (scheme, rest) = trimmed.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let allowed_scheme = scheme == "https" || (allow_websocket && scheme == "wss");
    if !allowed_scheme {
        return None;
    }
    // Support subdomain wildcard form `https://*.example.com[:port]` cleanly by
    // parsing with a dummy label and checking host validity.
    let (wildcard, authority) = match rest.strip_prefix("*.") {
        Some(after) => (true, after),
        None => (false, rest),
    };
    if authority.contains('*') || authority.contains('@') {
        return None;
    }
    let parse_target = if wildcard {
        format!("{scheme}://sub.{authority}")
    } else {
        format!("{scheme}://{authority}")
    };
    let parsed = Url::parse(&parse_target).ok()?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?;
    let normalized_host = if wildcard {
        let bare = host.strip_prefix("sub.")?;
        // Require at least two domain labels for wildcards (reject `https://*.com` / `https://*.localhost`).
        if !bare.contains('.') || bare.ends_with(".localhost") || bare == "localhost" {
            return None;
        }
        format!("*.{bare}")
    } else {
        if host.eq_ignore_ascii_case("localhost")
            || host.eq_ignore_ascii_case("127.0.0.1")
            || host == "[::1]"
        {
            return None;
        }
        host.to_owned()
    };
    let mut normalized = format!("{scheme}://{normalized_host}");
    if let Some(port) = parsed.port() {
        normalized.push_str(&format!(":{port}"));
    }
    // Block Patterm's own origins as defense-in-depth (even though opaque sandbox
    // + Origin guard already blocks them).
    for blocked in blocked_origins {
        if let Ok(blocked_url) = Url::parse(blocked)
            && let Some(blocked_host) = blocked_url.host_str()
        {
            let blocked_host = blocked_host.to_ascii_lowercase();
            let same_host = if wildcard {
                let suffix = normalized_host.trim_start_matches("*.");
                blocked_host == suffix || blocked_host.ends_with(&format!(".{suffix}"))
            } else {
                blocked_host == normalized_host
            };
            if same_host {
                return None;
            }
        }
    }
    Some(normalized)
}

fn convert_csp(csp: ResourceCsp) -> McpAppCsp {
    McpAppCsp {
        connect_domains: csp.connect_domains,
        resource_domains: csp.resource_domains,
        frame_domains: csp.frame_domains,
        base_uri_domains: csp.base_uri_domains,
    }
}

fn convert_permissions(perms: ResourcePermissions) -> McpAppPermissions {
    McpAppPermissions {
        camera: perms.camera,
        microphone: perms.microphone,
        geolocation: perms.geolocation,
        clipboard_write: perms.clipboard_write,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_csp_is_deny_by_default_and_opaque_sandbox() {
        let header = build_csp_header(&McpAppCsp::default(), &["http://127.0.0.1:8787".into()]);
        assert!(header.starts_with("sandbox allow-scripts allow-forms; default-src 'none';"));
        assert!(!header.contains("allow-same-origin"));
        assert!(!header.contains("allow-top-navigation"));
        assert!(!header.contains("allow-popups"));
        assert!(header.contains("connect-src 'none'"));
        assert!(header.contains("frame-src 'none'"));
        assert!(header.contains("base-uri 'none'"));
        assert!(header.contains("object-src 'none'"));
        assert!(header.contains("form-action 'none'"));
        assert!(header.contains("frame-ancestors 'self'"));
    }

    #[test]
    fn csp_builder_blocks_injection_insecure_schemes_and_patterm_origins() {
        let csp = McpAppCsp {
            connect_domains: vec![
                "https://api.example.com/v1?secret=1".into(),
                "wss://stream.example.com:8443".into(),
                "https://evil.example; script-src 'unsafe-eval' *".into(),
                "http://insecure.example.com".into(),
                "https://127.0.0.1:8787".into(),
                "https://box.tail1234.ts.net".into(),
                "https://*.tail1234.ts.net".into(),
                "*".into(),
                "javascript:alert(1)".into(),
            ],
            resource_domains: vec![
                "https://cdn.jsdelivr.net".into(),
                "https://*.static.example.org".into(),
                "wss://not-for-resources.example.com".into(),
                "https://*.com".into(),
                "data:".into(),
            ],
            frame_domains: vec!["https://embed.example.com".into()],
            base_uri_domains: vec![],
        };
        let header = build_csp_header(
            &csp,
            &[
                "http://127.0.0.1:8787".into(),
                "https://box.tail1234.ts.net".into(),
            ],
        );
        assert!(
            header.contains("connect-src https://api.example.com wss://stream.example.com:8443;")
        );
        assert!(!header.contains("evil.example"));
        assert!(!header.contains("unsafe-eval"));
        assert!(!header.contains("insecure.example.com"));
        assert!(!header.contains("127.0.0.1"));
        assert!(!header.contains("tail1234.ts.net"));
        assert!(header.contains(
            "script-src 'unsafe-inline' https://cdn.jsdelivr.net https://*.static.example.org;"
        ));
        assert!(!header.contains("not-for-resources.example.com"));
        assert!(!header.contains("https://*.com"));
        assert!(header.contains("frame-src https://embed.example.com;"));
        assert!(header.contains("base-uri 'none';"));
    }

    #[test]
    fn permissions_allow_attr_only_maps_spec_permissions() {
        assert_eq!(
            build_permissions_allow_attr(&McpAppPermissions::default()),
            ""
        );
        let perms = McpAppPermissions {
            camera: true,
            microphone: false,
            geolocation: true,
            clipboard_write: true,
        };
        assert_eq!(
            build_permissions_allow_attr(&perms),
            "camera; geolocation; clipboard-write"
        );
    }
}
