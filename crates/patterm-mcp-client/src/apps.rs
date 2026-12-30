//! MCP Apps extension (`io.modelcontextprotocol/ui`) metadata, capability
//! negotiation, and `ui://` resource decoding.
//!
//! Follows the official MCP Apps specification (`2026-01-26`):
//! - Client advertises `capabilities.extensions["io.modelcontextprotocol/ui"] = { "mimeTypes": ["text/html;profile=mcp-app"] }`.
//! - Tools bind a UI resource via `_meta.ui.resourceUri` (or legacy `_meta["ui/resourceUri"]`)
//!   and optional `_meta.ui.visibility` (`["model", "app"]` by default).
//! - UI resources use the `ui://` scheme with MIME type `text/html;profile=mcp-app`
//!   and optional `_meta.ui` (`csp`, `permissions`, `domain`, `prefersBorder`).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rmcp::model::{CallToolResult, MetaObject, ResourceContents, ServerPeerInfo};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::Error;

/// Official MCP Apps extension identifier.
pub const UI_EXTENSION_ID: &str = "io.modelcontextprotocol/ui";
/// Official MIME type for MCP App HTML resources.
pub const APP_MIME_TYPE: &str = "text/html;profile=mcp-app";
/// Stable MCP Apps protocol version (`2026-01-26`).
pub const APP_PROTOCOL_VERSION: &str = "2026-01-26";
/// Maximum decoded HTML payload accepted for a `ui://` resource (2 MiB).
pub const MAX_UI_HTML_BYTES: usize = 2 * 1024 * 1024;
/// Maximum total resource content bytes accepted from an app-initiated `resources/read` (2 MiB).
pub const MAX_APP_RESOURCE_BYTES: usize = 2 * 1024 * 1024;

/// Tool-level MCP Apps metadata extracted from `tool._meta`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolUiMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_uri: Option<String>,
    /// Allowed callers (`"model"`, `"app"`). Empty means spec default: both.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visibility: Vec<String>,
}

impl ToolUiMeta {
    /// Parses `_meta.ui` and legacy `_meta["ui/resourceUri"]` from an MCP tool.
    pub fn from_meta(meta: Option<&MetaObject>) -> Option<Self> {
        let map = &meta?.0;
        let ui = map.get("ui").and_then(Value::as_object);
        let resource_uri = ui
            .and_then(|obj| obj.get("resourceUri"))
            .and_then(Value::as_str)
            .or_else(|| map.get("ui/resourceUri").and_then(Value::as_str))
            .map(str::trim)
            .filter(|uri| !uri.is_empty())
            .map(str::to_owned);
        let visibility: Vec<String> = ui
            .and_then(|obj| obj.get("visibility"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if resource_uri.is_none() && visibility.is_empty() {
            return None;
        }
        Some(Self {
            resource_uri,
            visibility,
        })
    }

    /// Returns the validated `ui://` resource URI if present and valid.
    pub fn resource_uri(&self) -> Option<&str> {
        self.resource_uri
            .as_deref()
            .filter(|uri| is_ui_resource_uri(uri))
    }

    /// Whether the tool should be visible to and callable by the model.
    /// Defaults to `true` when `visibility` is omitted.
    pub fn visible_to_model(&self) -> bool {
        self.visibility.is_empty() || self.visibility.iter().any(|v| v == "model")
    }

    /// Whether the tool may be called from an MCP App view via `tools/call`.
    /// Defaults to `true` when `visibility` is omitted.
    pub fn visible_to_app(&self) -> bool {
        self.visibility.is_empty() || self.visibility.iter().any(|v| v == "app")
    }
}

/// Content Security Policy domain allowlists declared in a UI resource's `_meta.ui.csp`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceCsp {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connect_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frame_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_uri_domains: Vec<String>,
}

/// Browser sandbox permissions requested in `_meta.ui.permissions`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcePermissions {
    #[serde(default)]
    pub camera: bool,
    #[serde(default)]
    pub microphone: bool,
    #[serde(default)]
    pub geolocation: bool,
    #[serde(default)]
    pub clipboard_write: bool,
}

/// Resource-level UI metadata extracted from `_meta.ui` on a `ui://` resource.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceUiMeta {
    #[serde(default)]
    pub csp: ResourceCsp,
    #[serde(default)]
    pub permissions: ResourcePermissions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefers_border: Option<bool>,
}

impl ResourceUiMeta {
    pub fn from_meta(meta: Option<&MetaObject>) -> Self {
        let Some(ui) = meta.and_then(|m| m.0.get("ui")).and_then(Value::as_object) else {
            return Self::default();
        };
        let csp = ui
            .get("csp")
            .and_then(Value::as_object)
            .map(parse_csp)
            .unwrap_or_default();
        let permissions = ui
            .get("permissions")
            .map(parse_permissions)
            .unwrap_or_default();
        let domain = ui
            .get("domain")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let prefers_border = ui.get("prefersBorder").and_then(Value::as_bool);
        Self {
            csp,
            permissions,
            domain,
            prefers_border,
        }
    }
}

/// A validated HTML MCP App resource returned from `resources/read`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiResource {
    pub uri: String,
    pub mime_type: String,
    pub html: String,
    pub meta: ResourceUiMeta,
}

/// Full MCP `CallToolResult` preserved for delivery to an MCP App view over
/// `ui/notifications/tool-result` or in reply to a view-initiated `tools/call`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawCallResult {
    pub content: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    #[serde(default)]
    pub is_error: bool,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

impl RawCallResult {
    pub fn from_rmcp(result: &CallToolResult) -> Self {
        let content = result
            .content
            .iter()
            .filter_map(|block| serde_json::to_value(block).ok())
            .collect();
        let meta = result
            .meta
            .as_ref()
            .and_then(|m| serde_json::to_value(m).ok())
            .filter(|v| !v.is_null());
        Self {
            content,
            structured_content: result.structured_content.clone(),
            is_error: result.is_error == Some(true),
            meta,
        }
    }

    pub fn to_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("content".to_owned(), Value::Array(self.content.clone()));
        if let Some(structured) = &self.structured_content {
            obj.insert("structuredContent".to_owned(), structured.clone());
        }
        if self.is_error {
            obj.insert("isError".to_owned(), Value::Bool(true));
        }
        if let Some(meta) = &self.meta {
            obj.insert("_meta".to_owned(), meta.clone());
        }
        Value::Object(obj)
    }
}

/// Client capability payload for `io.modelcontextprotocol/ui`.
pub(crate) fn client_extension_capability() -> Map<String, Value> {
    match json!({ "mimeTypes": [APP_MIME_TYPE] }) {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Whether the server advertised `io.modelcontextprotocol/ui` during `initialize`.
pub fn server_supports_ui(info: Option<&ServerPeerInfo>) -> bool {
    info.and_then(|info| info.capabilities.extensions.as_ref())
        .is_some_and(|extensions| extensions.contains_key(UI_EXTENSION_ID))
}

/// Whether `uri` uses the MCP Apps `ui://` scheme with a non-empty authority/path.
pub fn is_ui_resource_uri(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix("ui://") else {
        return false;
    };
    !rest.is_empty() && !rest.chars().any(char::is_whitespace)
}

/// Whether a resource MIME type matches `text/html;profile=mcp-app`.
pub fn is_mcp_app_mime_type(mime_type: Option<&str>) -> bool {
    let Some(raw) = mime_type else {
        return false;
    };
    let mut parts = raw.split(';').map(str::trim);
    let Some(essence) = parts.next() else {
        return false;
    };
    if !essence.eq_ignore_ascii_case("text/html") {
        return false;
    }
    parts.any(|param| {
        let Some((key, value)) = param.split_once('=') else {
            return false;
        };
        let value = value.trim().trim_matches('"');
        key.trim().eq_ignore_ascii_case("profile") && value.eq_ignore_ascii_case("mcp-app")
    })
}

/// Validates and extracts a single HTML MCP App resource from `resources/read` contents.
pub fn parse_ui_resource(
    expected_uri: &str,
    contents: &[ResourceContents],
) -> Result<UiResource, Error> {
    if !is_ui_resource_uri(expected_uri) {
        return Err(Error::Request(format!(
            "MCP App resource URI must use the ui:// scheme: {expected_uri}"
        )));
    }
    let Some(item) = contents.first() else {
        return Err(Error::Request(format!(
            "MCP App resource {expected_uri} returned no content"
        )));
    };
    match item {
        ResourceContents::TextResourceContents {
            uri,
            mime_type,
            text,
            meta,
            ..
        } => {
            if !is_mcp_app_mime_type(mime_type.as_deref()) {
                return Err(Error::Request(format!(
                    "MCP App resource {uri} has unsupported MIME type {}",
                    mime_type.as_deref().unwrap_or("(missing)")
                )));
            }
            if text.len() > MAX_UI_HTML_BYTES {
                return Err(Error::Request(format!(
                    "MCP App resource {uri} exceeds the {} byte HTML limit",
                    MAX_UI_HTML_BYTES
                )));
            }
            Ok(UiResource {
                uri: uri.clone(),
                mime_type: mime_type
                    .clone()
                    .unwrap_or_else(|| APP_MIME_TYPE.to_owned()),
                html: text.clone(),
                meta: ResourceUiMeta::from_meta(meta.as_ref()),
            })
        }
        ResourceContents::BlobResourceContents {
            uri,
            mime_type,
            blob,
            meta,
            ..
        } => {
            if !is_mcp_app_mime_type(mime_type.as_deref()) {
                return Err(Error::Request(format!(
                    "MCP App resource {uri} has unsupported MIME type {}",
                    mime_type.as_deref().unwrap_or("(missing)")
                )));
            }
            // Reject oversized base64 before decoding.
            if blob.len() > (MAX_UI_HTML_BYTES / 3 + 2) * 4 {
                return Err(Error::Request(format!(
                    "MCP App resource {uri} exceeds the {} byte HTML limit",
                    MAX_UI_HTML_BYTES
                )));
            }
            let bytes = STANDARD.decode(blob.trim()).map_err(|_| {
                Error::Request(format!("MCP App resource {uri} blob is not valid base64"))
            })?;
            if bytes.len() > MAX_UI_HTML_BYTES {
                return Err(Error::Request(format!(
                    "MCP App resource {uri} exceeds the {} byte HTML limit",
                    MAX_UI_HTML_BYTES
                )));
            }
            let html = String::from_utf8(bytes).map_err(|_| {
                Error::Request(format!("MCP App resource {uri} blob is not valid UTF-8"))
            })?;
            Ok(UiResource {
                uri: uri.clone(),
                mime_type: mime_type
                    .clone()
                    .unwrap_or_else(|| APP_MIME_TYPE.to_owned()),
                html,
                meta: ResourceUiMeta::from_meta(meta.as_ref()),
            })
        }
        _ => Err(Error::Request(format!(
            "MCP App resource {expected_uri} returned an unsupported content variant"
        ))),
    }
}

fn parse_csp(obj: &Map<String, Value>) -> ResourceCsp {
    let list = |key: &str| -> Vec<String> {
        obj.get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    ResourceCsp {
        connect_domains: list("connectDomains"),
        resource_domains: list("resourceDomains"),
        frame_domains: list("frameDomains"),
        base_uri_domains: list("baseUriDomains"),
    }
}

fn parse_permissions(value: &Value) -> ResourcePermissions {
    let mut perms = ResourcePermissions::default();
    match value {
        // Canonical spec shape: { camera?: {}, microphone?: {}, geolocation?: {}, clipboardWrite?: {} }
        Value::Object(obj) => {
            perms.camera = obj
                .get("camera")
                .is_some_and(|v| !v.is_null() && *v != Value::Bool(false));
            perms.microphone = obj
                .get("microphone")
                .is_some_and(|v| !v.is_null() && *v != Value::Bool(false));
            perms.geolocation = obj
                .get("geolocation")
                .is_some_and(|v| !v.is_null() && *v != Value::Bool(false));
            perms.clipboard_write = obj
                .get("clipboardWrite")
                .or_else(|| obj.get("clipboard-write"))
                .is_some_and(|v| !v.is_null() && *v != Value::Bool(false));
        }
        // Compatibility shape seen in some YAML/SDK wrappers: ["clipboardWrite", ...]
        Value::Array(items) => {
            for item in items.iter().filter_map(Value::as_str) {
                match item.trim() {
                    "camera" => perms.camera = true,
                    "microphone" => perms.microphone = true,
                    "geolocation" => perms.geolocation = true,
                    "clipboardWrite" | "clipboard-write" => perms.clipboard_write = true,
                    _ => {}
                }
            }
        }
        _ => {}
    }
    perms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(value: Value) -> MetaObject {
        MetaObject(value.as_object().cloned().unwrap_or_default())
    }

    #[test]
    fn parses_canonical_and_legacy_tool_ui_meta() {
        let canonical = meta(json!({
            "ui": {
                "resourceUri": "ui://charts/revenue",
                "visibility": ["app"]
            }
        }));
        let parsed = ToolUiMeta::from_meta(Some(&canonical)).expect("canonical");
        assert_eq!(parsed.resource_uri(), Some("ui://charts/revenue"));
        assert!(!parsed.visible_to_model());
        assert!(parsed.visible_to_app());

        let legacy = meta(json!({
            "ui/resourceUri": "ui://legacy/widget"
        }));
        let parsed = ToolUiMeta::from_meta(Some(&legacy)).expect("legacy");
        assert_eq!(parsed.resource_uri(), Some("ui://legacy/widget"));
        assert!(parsed.visible_to_model());
        assert!(parsed.visible_to_app());

        let bad_scheme = meta(json!({
            "ui": { "resourceUri": "https://evil.example/app.html" }
        }));
        let parsed = ToolUiMeta::from_meta(Some(&bad_scheme)).expect("meta present");
        assert_eq!(parsed.resource_uri(), None);
    }

    #[test]
    fn validates_mcp_app_mime_types_and_parses_resource_meta() {
        assert!(is_mcp_app_mime_type(Some("text/html;profile=mcp-app")));
        assert!(is_mcp_app_mime_type(Some(
            "text/html; charset=utf-8; profile=\"mcp-app\""
        )));
        assert!(!is_mcp_app_mime_type(Some("text/html")));
        assert!(!is_mcp_app_mime_type(Some("application/javascript")));
        assert!(!is_mcp_app_mime_type(None));

        let meta = meta(json!({
            "ui": {
                "csp": {
                    "connectDomains": ["https://api.example.com"],
                    "resourceDomains": ["https://cdn.example.com"],
                    "frameDomains": ["https://embed.example.com"],
                    "baseUriDomains": []
                },
                "permissions": {
                    "clipboardWrite": {},
                    "camera": {}
                },
                "prefersBorder": true
            }
        }));
        let content = ResourceContents::text("<html><body>Hello</body></html>", "ui://srv/view")
            .with_mime_type(APP_MIME_TYPE)
            .with_meta(meta);
        let parsed = parse_ui_resource("ui://srv/view", &[content]).expect("valid resource");
        assert_eq!(parsed.html, "<html><body>Hello</body></html>");
        assert_eq!(
            parsed.meta.csp.connect_domains,
            vec!["https://api.example.com"]
        );
        assert_eq!(
            parsed.meta.csp.resource_domains,
            vec!["https://cdn.example.com"]
        );
        assert_eq!(
            parsed.meta.csp.frame_domains,
            vec!["https://embed.example.com"]
        );
        assert!(parsed.meta.permissions.clipboard_write);
        assert!(parsed.meta.permissions.camera);
        assert!(!parsed.meta.permissions.microphone);
        assert_eq!(parsed.meta.prefers_border, Some(true));
    }

    #[test]
    fn parses_base64_blob_resource_and_rejects_wrong_mime() {
        let blob = STANDARD.encode("<!doctype html><h1>Blob</h1>");
        let content = ResourceContents::blob(blob, "ui://srv/blob").with_mime_type(APP_MIME_TYPE);
        let parsed = parse_ui_resource("ui://srv/blob", &[content]).expect("valid blob");
        assert_eq!(parsed.html, "<!doctype html><h1>Blob</h1>");

        let plain = ResourceContents::text("<h1>No profile</h1>", "ui://srv/plain")
            .with_mime_type("text/html");
        assert!(parse_ui_resource("ui://srv/plain", &[plain]).is_err());
    }
}
