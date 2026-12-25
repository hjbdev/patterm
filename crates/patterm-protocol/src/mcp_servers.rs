//! Settings → MCP servers: the user's external MCP servers, their sign-in
//! and their tools' code-mode permissions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// How a harness without its own code mode reaches a server: through
/// Patterm's `execute` namespaces, or natively. OpenCode always gets it
/// natively.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpDelivery {
    #[default]
    Codemode,
    Direct,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpAuth {
    None,
    #[default]
    Oauth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpToolPolicy {
    Allow,
    Ask,
    Deny,
}

/// A sign-in waiting for its redirect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSignInPending {
    pub authorization_url: String,
    pub redirect_uri: String,
    /// A loopback redirect completes on its own only on the machine running
    /// Patterm; elsewhere the browser shows an error and the URL is pasted
    /// back.
    pub loopback: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSignInState {
    pub signed_in: bool,
    /// ISO 8601.
    pub expires_at: Option<String>,
    pub pending: Option<McpSignInPending>,
}

/// One server as Settings shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerView {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub delivery: McpDelivery,
    #[serde(flatten)]
    pub transport: McpTransport,
    /// Saved code-mode policies for its tools.
    pub override_count: u32,
    pub created_at: String,
    pub updated_at: String,
    /// Only for HTTP servers that sign in.
    pub sign_in: Option<McpSignInState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum McpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
        auth: McpAuth,
        oauth_client_id: Option<String>,
        oauth_client_secret: Option<String>,
        oauth_scopes: Option<String>,
    },
}

/// Where sign-in redirects land when no fallback is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpRedirect {
    Origin,
    Loopback,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerList {
    pub servers: Vec<McpServerView>,
    pub patterm_override_count: u32,
    pub redirect: McpRedirect,
}

/// Adds a server, or edits the one `id` names. (`deny_unknown_fields`
/// doesn't combine with `flatten`; the transport's fields are checked.)
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveMcpServer {
    pub id: Option<String>,
    pub name: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub delivery: McpDelivery,
    #[serde(flatten)]
    pub transport: SaveMcpTransport,
}

fn enabled() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum SaveMcpTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        #[serde(default)]
        auth: McpAuth,
        #[serde(default)]
        oauth_client_id: Option<String>,
        #[serde(default)]
        oauth_client_secret: Option<String>,
        #[serde(default)]
        oauth_scopes: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerDeleted {
    pub deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpImportAdded {
    pub name: String,
    /// The harnesses whose settings named it.
    pub from: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpImportSkipped {
    pub harness: Option<String>,
    pub name: String,
    pub reason: String,
}

/// Servers copied in from the harnesses' own settings, which are only read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpImportResult {
    pub added: Vec<McpImportAdded>,
    pub skipped: Vec<McpImportSkipped>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpTestResult {
    pub ok: bool,
    pub tools: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpSignInVia {
    #[default]
    Auto,
    Loopback,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartMcpSignIn {
    #[serde(default)]
    pub via: McpSignInVia,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSignInStart {
    pub server_id: String,
    /// None when the server needed no new sign-in.
    pub authorization_url: Option<String>,
    pub redirect_uri: String,
    pub loopback: bool,
    pub signed_in: bool,
}

/// A redirect URL, from the callback route or pasted by the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpCallbackUrl {
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSignedIn {
    pub server_id: String,
    pub name: String,
}

/// A pasted address: a Patterm MCP sign-in redirect is completed; anything
/// else is left for normal pasting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCallbackPaste {
    pub handled: bool,
    /// The server signed in to, when handled.
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolAnnotations {
    #[serde(rename = "readOnlyHint", skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(rename = "destructiveHint", skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(rename = "idempotentHint", skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(rename = "openWorldHint", skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolPermission {
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<McpToolAnnotations>,
    /// `allow` or `ask`.
    pub default_policy: McpToolPolicy,
    #[serde(rename = "override")]
    pub override_policy: Option<McpToolPolicy>,
    pub effective_policy: McpToolPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolPermissions {
    /// A server ID, or `patterm` for Patterm's own tools.
    pub server_key: String,
    pub server_name: String,
    pub tools: Vec<McpToolPermission>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetMcpToolPermission {
    pub tool_name: String,
    /// None clears the saved policy, back to the default.
    pub policy: Option<McpToolPolicy>,
}
