//! Settings › MCP servers (`McpServerSettings.vue` and `useMcpServers`).
//!
//! The server list is kept redacted: environment values, header values and OAuth client secrets
//! are dropped as soon as a reply is parsed. Full credentials are read only into an open editor
//! ([`McpEditor`]) or as part of a save payload, and are dropped on close, host change,
//! reconnect and sign-in reset. Every request is fenced to the Settings host choice and the
//! connection, and carries a per-action token so a late reply can never land on another host or
//! a newer dialog.
//!
//! Credentials are never sent to a changed destination silently. Changing a server's URL or
//! command/arguments with saved or entered credentials asks the owner to remove them or keep
//! them explicitly before the save proceeds. Toggles read the pinned host's fresh record before
//! saving so they never blank secrets from a stale redacted copy.

use std::collections::{BTreeMap, HashMap, HashSet};

use patterm_protocol::mcp_servers::{
    McpAuth, McpCallbackPaste, McpCallbackUrl, McpDelivery, McpImportResult, McpRedirect,
    McpServerList, McpServerView, McpSignInStart, McpSignInVia, McpSignedIn, McpTestResult,
    McpToolPermission, McpToolPermissions, McpToolPolicy, McpTransport, SaveMcpServer,
    SaveMcpTransport, SetMcpToolPermission, StartMcpSignIn,
};
use rune::TextEdit;
use rune_kit::SelectState;
use serde_json::{Value, json};

use crate::net::NetCommand;
use crate::state::hosts::{HostList, HostPin, HostScope};
use crate::state::shell::Feedback;
use crate::state::{AppState, ConnState, Tab, url_encode_component, uuid};

/// A server's Settings test: under way, or its result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpTestState {
    Running,
    Done(McpTestResult),
}

impl McpTestState {
    /// The line under a tested server: `N tools`, or the error (`testSummary`).
    pub fn summary(&self) -> Option<(bool, String)> {
        let Self::Done(r) = self else {
            return None;
        };
        if !r.ok {
            return Some((
                false,
                r.error
                    .clone()
                    .unwrap_or_else(|| "Could not connect".into()),
            ));
        }
        let n = r.tools.len();
        Some((
            true,
            format!("OK · {n} {}", if n == 1 { "tool" } else { "tools" }),
        ))
    }

    /// Hover detail: the tools' names, or the error (`testTitle`).
    pub fn title(&self) -> Option<String> {
        let Self::Done(r) = self else {
            return None;
        };
        Some(if r.ok {
            r.tools.join(", ")
        } else {
            r.error.clone().unwrap_or_default()
        })
    }
}

/// How a server is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpKind {
    Stdio,
    Http,
}

/// One key/value row in the HTTP headers or stdio environment editor.
#[derive(Clone)]
pub struct KeyValueField {
    pub key: TextEdit,
    pub value: TextEdit,
}

impl KeyValueField {
    fn new(key: &str, value: &str) -> Self {
        Self {
            key: TextEdit::new(key),
            value: TextEdit::new(value),
        }
    }

    fn empty() -> Self {
        Self {
            key: TextEdit::new(""),
            value: TextEdit::new(""),
        }
    }
}

/// Credential names saved for a server, without their values, for the destination review.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct CredentialSummary {
    env_keys: Vec<String>,
    header_keys: Vec<String>,
    oauth_client_id: bool,
    oauth_client_secret: bool,
    oauth_scopes: bool,
    signed_in: bool,
    pending: bool,
}

impl CredentialSummary {
    fn of(server: &McpServerView) -> Self {
        let mut summary = Self::default();
        match &server.transport {
            McpTransport::Stdio { env, .. } => summary.env_keys = env.keys().cloned().collect(),
            McpTransport::Http {
                headers,
                oauth_client_id,
                oauth_client_secret,
                oauth_scopes,
                ..
            } => {
                summary.header_keys = headers.keys().cloned().collect();
                summary.oauth_client_id = oauth_client_id
                    .as_deref()
                    .is_some_and(|v| !v.trim().is_empty());
                summary.oauth_client_secret = oauth_client_secret
                    .as_deref()
                    .is_some_and(|v| !v.trim().is_empty());
                summary.oauth_scopes = oauth_scopes
                    .as_deref()
                    .is_some_and(|v| !v.trim().is_empty());
            }
        }
        if let Some(sign_in) = &server.sign_in {
            summary.signed_in = sign_in.signed_in;
            summary.pending = sign_in.pending.is_some();
        }
        summary
    }

    fn has_any(&self) -> bool {
        !self.env_keys.is_empty()
            || !self.header_keys.is_empty()
            || self.oauth_client_id
            || self.oauth_client_secret
            || self.oauth_scopes
            || self.signed_in
            || self.pending
    }

    fn describe(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.env_keys.is_empty() {
            parts.push(format!(
                "environment variables ({})",
                self.env_keys.join(", ")
            ));
        }
        if !self.header_keys.is_empty() {
            parts.push(format!("headers ({})", self.header_keys.join(", ")));
        }
        let mut oauth = Vec::new();
        if self.oauth_client_id {
            oauth.push("client ID");
        }
        if self.oauth_client_secret {
            oauth.push("client secret");
        }
        if self.oauth_scopes {
            oauth.push("scopes");
        }
        if !oauth.is_empty() {
            parts.push(format!("OAuth {}", oauth.join(", ")));
        }
        if self.signed_in {
            parts.push("saved sign-in".into());
        }
        if self.pending {
            parts.push("sign-in in progress".into());
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

/// The explicit destination-change confirmation for an editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestinationReview {
    pub old: String,
    pub current: String,
}

pub(super) enum PendingEdit {
    Loading {
        token: String,
    },
    VerifySave {
        token: String,
        payload: SaveMcpServer,
    },
    Submitting {
        token: String,
    },
}

/// The MCP server editor. It holds credentials only while open; `Debug` is deliberately not
/// derived because fields can contain secrets or sign-in callback codes.
pub struct McpEditor {
    pub original: Option<McpServerView>,
    original_credentials: CredentialSummary,
    pub(super) pending: Option<PendingEdit>,
    pub loading: bool,
    pub loaded: bool,
    pub busy: bool,
    pub name: TextEdit,
    pub kind: McpKind,
    pub url: TextEdit,
    pub command: TextEdit,
    pub args: TextEdit,
    pub headers: Vec<KeyValueField>,
    pub env: Vec<KeyValueField>,
    pub auth: McpAuth,
    pub auth_select: SelectState,
    pub advanced_open: bool,
    pub oauth_client_id: TextEdit,
    pub oauth_client_secret: TextEdit,
    pub oauth_scopes: TextEdit,
    pub delivery: McpDelivery,
    pub enabled: bool,
    pub error: Option<String>,
    pub destination_review: Option<DestinationReview>,
    pub(crate) destination_confirmed: bool,
    pub pin: HostPin,
}

impl McpEditor {
    fn new(pin: HostPin) -> Self {
        Self {
            original: None,
            original_credentials: CredentialSummary::default(),
            pending: None,
            loading: false,
            loaded: true,
            busy: false,
            name: TextEdit::new(""),
            kind: McpKind::Http,
            url: TextEdit::new(""),
            command: TextEdit::new(""),
            args: TextEdit::new(""),
            headers: Vec::new(),
            env: Vec::new(),
            auth: McpAuth::Oauth,
            auth_select: SelectState::default(),
            advanced_open: false,
            oauth_client_id: TextEdit::new(""),
            oauth_client_secret: TextEdit::new(""),
            oauth_scopes: TextEdit::new(""),
            delivery: McpDelivery::Codemode,
            enabled: true,
            error: None,
            destination_review: None,
            destination_confirmed: false,
            pin,
        }
    }

    fn clear_credentials(&mut self) {
        self.headers.clear();
        self.env.clear();
        self.oauth_client_id = TextEdit::new("");
        self.oauth_client_secret = TextEdit::new("");
        self.oauth_scopes = TextEdit::new("");
        self.advanced_open = false;
    }
}

/// Settings › code-mode tool permissions dialog state.
pub struct McpPermissions {
    pub server_key: String,
    pub server_name: String,
    pub tools: Vec<McpToolPermission>,
    pub filter: TextEdit,
    pub loading: bool,
    pub error: Option<String>,
    pub saving: Option<String>,
    pub selects: HashMap<String, SelectState>,
    pub(super) load_token: Option<String>,
    pub(super) pin: HostPin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ServerActionKind {
    SignIn,
    SignOut,
    CancelSignIn,
    CompleteSignIn,
    Delete,
}

pub(super) struct PendingAction {
    pub(super) id: String,
    pub(super) kind: ServerActionKind,
}

pub(super) struct PendingToggle {
    pub(super) id: String,
    pub(super) enabled: bool,
    pub(super) pin: HostPin,
}

pub(super) struct PendingEditSave {
    pub(super) token: String,
}

pub(super) struct PendingPermSet {
    pub(super) token: String,
    pub(super) server_key: String,
    pub(super) tool_name: String,
    pub(super) policy: Option<McpToolPolicy>,
}

pub(super) enum McpAction {
    OpenUrl(String),
}

/// MCP server settings state, held on [`super::SettingsUiState`].
pub struct McpSettings {
    pub servers: Vec<McpServerView>,
    pub patterm_override_count: u32,
    pub redirect: McpRedirect,
    pub loaded: bool,
    pub editor: Option<McpEditor>,
    pub tests: HashMap<String, McpTestState>,
    pub import_busy: bool,
    pub import_result: Option<McpImportResult>,
    pub pasted: HashMap<String, TextEdit>,
    pub permissions: Option<McpPermissions>,
    pub(super) busy: HashSet<String>,
    pub(super) list_seq: u64,
    pub(super) list_in_flight: Option<u64>,
    pub(super) import_token: Option<String>,
    pub(super) pending_actions: HashMap<String, PendingAction>,
    pub(super) pending_toggles: HashMap<String, PendingToggle>,
    pub(super) pending_edit_save: Option<PendingEditSave>,
    pub(super) pending_perm_sets: Vec<PendingPermSet>,
    pub(crate) pending_callback_pastes: HashSet<String>,
    pub(super) poll_at: Option<f64>,
    pub(super) actions: Vec<McpAction>,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            servers: Vec::new(),
            patterm_override_count: 0,
            redirect: McpRedirect::Loopback,
            loaded: false,
            editor: None,
            tests: HashMap::new(),
            import_busy: false,
            import_result: None,
            pasted: HashMap::new(),
            permissions: None,
            busy: HashSet::new(),
            list_seq: 0,
            list_in_flight: None,
            import_token: None,
            pending_actions: HashMap::new(),
            pending_toggles: HashMap::new(),
            pending_edit_save: None,
            pending_perm_sets: Vec::new(),
            pending_callback_pastes: HashSet::new(),
            poll_at: None,
            actions: Vec::new(),
        }
    }
}

impl McpSettings {
    /// Offline demo fixtures for the MCP page.
    pub fn demo() -> Self {
        let servers = vec![
            demo_mcp(
                "mcp_linear",
                "linear",
                true,
                McpDelivery::Codemode,
                McpTransport::Http {
                    url: "https://mcp.linear.app/mcp".into(),
                    headers: BTreeMap::new(),
                    auth: McpAuth::Oauth,
                    oauth_client_id: None,
                    oauth_client_secret: None,
                    oauth_scopes: None,
                },
            ),
            demo_mcp(
                "mcp_fs",
                "filesystem",
                true,
                McpDelivery::Direct,
                McpTransport::Stdio {
                    command: "npx".into(),
                    args: vec![
                        "-y".into(),
                        "@modelcontextprotocol/server-filesystem".into(),
                    ],
                    env: BTreeMap::new(),
                },
            ),
            demo_mcp(
                "mcp_sentry",
                "sentry",
                false,
                McpDelivery::Codemode,
                McpTransport::Http {
                    url: "https://mcp.sentry.dev/mcp".into(),
                    headers: BTreeMap::new(),
                    auth: McpAuth::None,
                    oauth_client_id: None,
                    oauth_client_secret: None,
                    oauth_scopes: None,
                },
            ),
        ];
        Self {
            loaded: true,
            redirect: McpRedirect::Origin,
            servers,
            ..Self::default()
        }
    }

    pub fn has_modal_open(&self) -> bool {
        self.editor.is_some() || self.permissions.is_some()
    }

    /// Forget everything held for the chosen host, including credentials and pasted sign-in
    /// codes. Called on host switches, leaving a paired host, disconnect and auth loss.
    pub(super) fn reset_host(&mut self) {
        self.servers.clear();
        self.patterm_override_count = 0;
        self.redirect = McpRedirect::Loopback;
        self.loaded = false;
        self.editor = None;
        self.tests.clear();
        self.import_busy = false;
        self.import_result = None;
        self.pasted.clear();
        self.permissions = None;
        self.busy.clear();
        self.list_in_flight = None;
        self.import_token = None;
        self.pending_actions.clear();
        self.pending_toggles.clear();
        self.pending_edit_save = None;
        self.pending_perm_sets.clear();
        self.pending_callback_pastes.clear();
        self.poll_at = None;
        self.actions.clear();
    }

    fn busy(&self, id: &str) -> bool {
        self.busy.contains(id)
    }

    pub fn busy_action(&self, id: &str) -> bool {
        self.busy.contains(id)
    }
}

pub(super) fn demo_mcp(
    id: &str,
    name: &str,
    enabled: bool,
    delivery: McpDelivery,
    transport: McpTransport,
) -> McpServerView {
    McpServerView {
        id: id.into(),
        name: name.into(),
        enabled,
        delivery,
        transport,
        override_count: 0,
        created_at: "2026-12-01T10:00:00Z".into(),
        updated_at: "2026-12-09T10:00:00Z".into(),
        sign_in: None,
    }
}

/// The request a server's Test sends to `path` (from [`AppState::host_write_path`]); its reply
/// comes back as `settings:mcp_test:{id}`, fenced to the host choice.
pub(super) fn mcp_test_command(scope: &HostScope, id: &str, path: String) -> NetCommand {
    NetCommand::HttpPost {
        id: scope.fence(&format!("settings:mcp_test:{id}")),
        path,
        body: Some(json!({})),
    }
}

/// `/api/mcp-servers/{id}/test` for a server.
pub(super) fn mcp_test_path(id: &str) -> String {
    format!("/api/mcp-servers/{}/test", url_encode_component(id))
}

/// The host's MCP server list read, fenced to the host choice and read generation.
pub(super) fn mcp_list_command(scope: &HostScope, seq: u64) -> NetCommand {
    NetCommand::HttpGet {
        id: scope.fence(&format!("settings:mcp:list:{seq}")),
        path: scope.path("/api/mcp-servers"),
    }
}

/// Whether clipboard text is a Patterm MCP loopback sign-in callback, matching Vue's
/// `isMcpCallbackPaste`: a single trimmed HTTP localhost/loopback URL under 8 KiB with
/// `state=` and a `code=` or `error=` query parameter. The callback address carries an
/// authorisation code and must never be inserted into a thread or shell by accident.
fn trim_callback_text(text: &str) -> &str {
    text.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
}

pub(crate) fn is_mcp_callback_paste(text: &str) -> bool {
    let trimmed = trim_callback_text(text);
    if trimmed.is_empty()
        || trimmed.encode_utf16().count() >= 8192
        || trimmed
            .chars()
            .any(|ch| ch.is_whitespace() || ch == '\u{feff}')
        || !trimmed.contains("state=")
    {
        return false;
    }
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return false;
    };
    let Some((authority, path)) = rest.split_once('/') else {
        return false;
    };
    let Some((host, port)) = authority.rsplit_once(':') else {
        return false;
    };
    if !matches!(host, "localhost" | "127.0.0.1" | "[::1]")
        || port.is_empty()
        || !port.chars().all(|ch| ch.is_ascii_digit())
    {
        return false;
    }
    ["?code=", "&code=", "?error=", "&error="]
        .iter()
        .any(|needle| path.contains(needle))
}

/// The local host-owned callback completion request. Deliberately never carries `?host=`, so
/// an authorisation code is only offered to this Patterm host and never forwarded to a peer.
pub(super) fn mcp_callback_paste_command(scope: &HostScope, token: &str, url: &str) -> NetCommand {
    NetCommand::HttpPost {
        id: scope.fence(&format!("settings:mcp:callback_paste:{token}")),
        path: "/api/mcp-sign-in/paste".into(),
        body: serde_json::to_value(McpCallbackUrl {
            url: url.to_owned(),
        })
        .ok(),
    }
}

/// A server as Settings keeps it: without env values, headers or the OAuth client secret,
/// which `GET /api/mcp-servers` returns in the clear and which Settings holds only while editing.
pub(super) fn redact_mcp(mut server: McpServerView) -> McpServerView {
    match &mut server.transport {
        McpTransport::Stdio { env, .. } => env.clear(),
        McpTransport::Http {
            headers,
            oauth_client_secret,
            ..
        } => {
            headers.clear();
            *oauth_client_secret = None;
        }
    }
    server
}

fn rows_record(rows: &[KeyValueField]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for row in rows {
        let key = row.key.text.trim();
        if !key.is_empty() {
            map.insert(key.to_owned(), row.value.text.clone());
        }
    }
    map
}

fn split_args(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

fn optional_trim(edit: &TextEdit) -> Option<String> {
    let value = edit.text.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

pub(super) fn editor_payload(ed: &McpEditor) -> SaveMcpServer {
    let name = ed.name.text.trim().to_owned();
    let transport = match ed.kind {
        McpKind::Http => {
            let oauth = ed.auth == McpAuth::Oauth;
            SaveMcpTransport::Http {
                url: ed.url.text.trim().to_owned(),
                headers: rows_record(&ed.headers),
                auth: ed.auth,
                oauth_client_id: oauth.then(|| optional_trim(&ed.oauth_client_id)).flatten(),
                oauth_client_secret: oauth
                    .then(|| optional_trim(&ed.oauth_client_secret))
                    .flatten(),
                oauth_scopes: oauth.then(|| optional_trim(&ed.oauth_scopes)).flatten(),
            }
        }
        McpKind::Stdio => SaveMcpTransport::Stdio {
            command: ed.command.text.trim().to_owned(),
            args: split_args(&ed.args.text),
            env: rows_record(&ed.env),
        },
    };
    SaveMcpServer {
        id: ed.original.as_ref().map(|server| server.id.clone()),
        name,
        enabled: ed.enabled,
        delivery: ed.delivery,
        transport,
    }
}

fn editor_view_transport(ed: &McpEditor) -> McpTransport {
    match ed.kind {
        McpKind::Http => McpTransport::Http {
            url: ed.url.text.trim().to_owned(),
            headers: rows_record(&ed.headers),
            auth: ed.auth,
            oauth_client_id: if ed.auth == McpAuth::Oauth {
                optional_trim(&ed.oauth_client_id)
            } else {
                None
            },
            oauth_client_secret: if ed.auth == McpAuth::Oauth {
                optional_trim(&ed.oauth_client_secret)
            } else {
                None
            },
            oauth_scopes: if ed.auth == McpAuth::Oauth {
                optional_trim(&ed.oauth_scopes)
            } else {
                None
            },
        },
        McpKind::Stdio => McpTransport::Stdio {
            command: ed.command.text.trim().to_owned(),
            args: split_args(&ed.args.text),
            env: rows_record(&ed.env),
        },
    }
}

fn fill_editor_from_server(ed: &mut McpEditor, server: &McpServerView) {
    ed.original = Some(redact_mcp(server.clone()));
    ed.original_credentials = CredentialSummary::of(server);
    ed.name = TextEdit::new(&server.name);
    ed.enabled = server.enabled;
    ed.delivery = server.delivery;
    match &server.transport {
        McpTransport::Http {
            url,
            headers,
            auth,
            oauth_client_id,
            oauth_client_secret,
            oauth_scopes,
        } => {
            ed.kind = McpKind::Http;
            ed.url = TextEdit::new(url);
            ed.headers = headers
                .iter()
                .map(|(key, value)| KeyValueField::new(key, value))
                .collect();
            ed.auth = *auth;
            ed.oauth_client_id = TextEdit::new(oauth_client_id.as_deref().unwrap_or(""));
            ed.oauth_client_secret = TextEdit::new(oauth_client_secret.as_deref().unwrap_or(""));
            ed.oauth_scopes = TextEdit::new(oauth_scopes.as_deref().unwrap_or(""));
            ed.command = TextEdit::new("");
            ed.args = TextEdit::new("");
            ed.env.clear();
        }
        McpTransport::Stdio { command, args, env } => {
            ed.kind = McpKind::Stdio;
            ed.command = TextEdit::new(command);
            ed.args = TextEdit::new(args.join("\n"));
            ed.env = env
                .iter()
                .map(|(key, value)| KeyValueField::new(key, value))
                .collect();
            ed.url = TextEdit::new("");
            ed.headers.clear();
            ed.auth = McpAuth::Oauth;
            ed.oauth_client_id = TextEdit::new("");
            ed.oauth_client_secret = TextEdit::new("");
            ed.oauth_scopes = TextEdit::new("");
        }
    }
    ed.advanced_open = !ed.oauth_client_id.text.trim().is_empty()
        || !ed.oauth_client_secret.text.trim().is_empty()
        || !ed.oauth_scopes.text.trim().is_empty();
    ed.destination_review = None;
    ed.destination_confirmed = false;
    ed.error = None;
    ed.loading = false;
    ed.loaded = true;
    ed.busy = false;
    ed.pending = None;
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Destination {
    Http(String),
    Stdio(String, Vec<String>),
}

fn view_destination(transport: &McpTransport) -> Destination {
    match transport {
        McpTransport::Http { url, .. } => Destination::Http(url.trim().to_owned()),
        McpTransport::Stdio { command, args, .. } => {
            Destination::Stdio(command.trim().to_owned(), args.clone())
        }
    }
}

fn editor_destination(ed: &McpEditor) -> Destination {
    match ed.kind {
        McpKind::Http => Destination::Http(ed.url.text.trim().to_owned()),
        McpKind::Stdio => {
            Destination::Stdio(ed.command.text.trim().to_owned(), split_args(&ed.args.text))
        }
    }
}

fn current_credentials(ed: &McpEditor) -> CredentialSummary {
    match ed.kind {
        McpKind::Http => {
            let oauth = ed.auth == McpAuth::Oauth;
            CredentialSummary {
                header_keys: rows_record(&ed.headers).into_keys().collect(),
                oauth_client_id: oauth && optional_trim(&ed.oauth_client_id).is_some(),
                oauth_client_secret: oauth && optional_trim(&ed.oauth_client_secret).is_some(),
                oauth_scopes: oauth && optional_trim(&ed.oauth_scopes).is_some(),
                ..Default::default()
            }
        }
        McpKind::Stdio => CredentialSummary {
            env_keys: rows_record(&ed.env).into_keys().collect(),
            ..Default::default()
        },
    }
}

fn validate_editor(ed: &McpEditor) -> Result<(), String> {
    let name = ed.name.text.trim();
    if name.is_empty() {
        return Err("Give the server a name.".into());
    }
    if name.chars().count() > 64
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err("Use 1–64 letters, digits, hyphens, or underscores".into());
    }
    if name.eq_ignore_ascii_case("patterm") {
        return Err("The name patterm is reserved for Patterm's own server".into());
    }
    match ed.kind {
        McpKind::Http => {
            let target = ed.url.text.trim();
            let lower = target.to_ascii_lowercase();
            if target.is_empty() || !(lower.starts_with("http://") || lower.starts_with("https://"))
            {
                return Err("Use an http or https URL".into());
            }
        }
        McpKind::Stdio => {
            if ed.command.text.trim().is_empty() {
                return Err("Command is required".into());
            }
        }
    }
    Ok(())
}

pub(crate) fn harness_label_for_import(id: &str) -> String {
    match id {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "agy" => "Antigravity".into(),
        other => other.to_owned(),
    }
}

impl AppState {
    /// Path for a pinned host's MCP request, or `None` after setting the page error. Reads and
    /// writes both require a live connection to the pinned host; nothing falls back to this host.
    fn mcp_pinned_path(&mut self, pin: &HostPin, path: &str) -> Option<String> {
        let live = self.conn == ConnState::Live;
        let target = self
            .host_write_path(HostList::Connected, &self.settings.host, pin, path)
            .filter(|_| live);
        if target.is_none() {
            self.settings.error = Some(match pin.host.as_deref() {
                Some(host) if self.settings.host.holds(pin) => {
                    format!("{host} isn't connected, so nothing was changed.")
                }
                _ if !self.settings.host.holds(pin) => {
                    "Settings moved to another host, so nothing was changed.".into()
                }
                _ => "Not connected, so nothing was changed.".into(),
            });
        }
        target
    }

    /// The current host list request, fenced to the host choice.
    pub(super) fn mcp_reload_list(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        let seq = self.settings.mcp.list_seq.wrapping_add(1).max(1);
        self.settings.mcp.list_seq = seq;
        self.settings.mcp.list_in_flight = Some(seq);
        self.settings_send(mcp_list_command(&self.settings.host, seq));
    }

    /// Drop the open editor without credentials leaking beyond a save already in flight.
    pub fn settings_close_mcp_editor(&mut self) {
        if self
            .settings
            .mcp
            .editor
            .as_ref()
            .is_some_and(|editor| editor.busy)
        {
            return;
        }
        self.settings.mcp.editor = None;
    }

    /// Clear transient MCP state when Settings is left. A paired host's data is dropped by
    /// `settings_on_leave` after this; for this host the redacted list stays, while credentials
    /// and callback codes are dropped. A save already sent may still finish and update the list.
    pub(super) fn mcp_on_leave(&mut self) {
        self.settings.mcp.actions.clear();
        self.settings.mcp.editor = None;
        self.settings.mcp.permissions = None;
        self.settings.mcp.pasted.clear();
        self.settings.mcp.import_result = None;
        self.settings.mcp.poll_at = None;
    }

    /// A new connection forgets credentials, pasted callback codes and pending actions. The
    /// host choice is refenced by the caller, so replies from the old connection are dropped
    /// and nothing is replayed.
    pub(super) fn mcp_on_connected(&mut self) {
        let lost_callback = !self.settings.mcp.pending_callback_pastes.is_empty();
        let mcp = &mut self.settings.mcp;
        mcp.pending_callback_pastes.clear();
        mcp.editor = None;
        mcp.permissions = None;
        mcp.pasted.clear();
        mcp.import_busy = false;
        mcp.import_result = None;
        mcp.import_token = None;
        mcp.busy.clear();
        mcp.pending_actions.clear();
        mcp.pending_toggles.clear();
        mcp.pending_edit_save = None;
        mcp.pending_perm_sets.clear();
        mcp.list_in_flight = None;
        mcp.poll_at = None;
        mcp.actions.clear();
        if lost_callback {
            self.mcp_callback_paste_unconfirmed();
        }
    }

    /// Explain that a pasted callback could not be confirmed, pointing to the explicit field
    /// without inserting anything into the current session or shell.
    pub(super) fn mcp_callback_paste_unconfirmed(&mut self) {
        self.shell.feedback = Some((
            Feedback::ActionFailed(
                "Couldn't confirm the pasted MCP sign-in address. If sign-in is still pending, paste the address into the server's sign-in field in Settings → MCP servers."
                    .into(),
            ),
            None,
        ));
    }

    /// Detect and consume a pasted MCP loopback callback. The address is only posted to this
    /// host's `/api/mcp-sign-in/paste`, never to the paired Settings host or into a thread or
    /// shell. Ordinary text returns `false` so the caller keeps its normal paste behaviour.
    pub fn mcp_intercept_callback_paste(&mut self, text: &str) -> bool {
        if !is_mcp_callback_paste(text) {
            return false;
        }
        let url = trim_callback_text(text);
        if self.conn != ConnState::Live {
            self.shell.feedback = Some((
                Feedback::ActionFailed(
                    "MCP sign-in needs a live connection to this host. Reconnect, then paste the address into the server's sign-in field in Settings → MCP servers."
                        .into(),
                ),
                None,
            ));
            return true;
        }
        let token = uuid::new_v4().to_string();
        self.settings
            .mcp
            .pending_callback_pastes
            .insert(token.clone());
        // Local sign-in works even when the Settings picker points at an offline peer.
        if let Some(net) = &self.net {
            net.send(mcp_callback_paste_command(&self.settings.host, &token, url));
        }
        true
    }

    /// Deliver any pending OAuth sign-in page opens through the runtime. Authorization URLs
    /// can carry sensitive state, so they use the redacted open path.
    pub(crate) fn mcp_flush_actions(&mut self, tx: &mut rune::Tx) {
        let actions: Vec<McpAction> = std::mem::take(&mut self.settings.mcp.actions);
        for action in actions {
            match action {
                McpAction::OpenUrl(url) => {
                    if let Err(error) = tx.open_url_redacted(&url) {
                        self.settings.error =
                            Some(format!("Could not open the sign-in page: {error}"));
                    }
                }
            }
        }
    }

    /// Poll the paired host while a sign-in is pending; its events are not relayed here.
    pub(crate) fn mcp_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        if self.conn != ConnState::Live
            || self.tab != Tab::Settings
            || self.settings.host.selected().is_none()
        {
            self.settings.mcp.poll_at = None;
            return false;
        }
        let pending = self.settings.mcp.servers.iter().any(|server| {
            server
                .sign_in
                .as_ref()
                .and_then(|state| state.pending.as_ref())
                .is_some()
        });
        if !pending {
            self.settings.mcp.poll_at = None;
            return false;
        }
        let target = match self.settings.mcp.poll_at {
            Some(target) => target,
            None => {
                let target = now + 2.0;
                self.settings.mcp.poll_at = Some(target);
                target
            }
        };
        if now >= target {
            self.settings.mcp.poll_at = Some(now + 2.0);
            if self.settings.mcp.list_in_flight.is_none() {
                self.mcp_reload_list();
            }
        }
        let next = self.settings.mcp.poll_at.unwrap_or(now + 2.0);
        tx.wake_after(std::time::Duration::from_secs_f64((next - now).max(0.05)));
        false
    }

    // ── List, test, toggle, delete ─────────────────────────────────────────

    /// Settings › MCP servers Test: connects, lists the server's tools and, when they've
    /// changed, refreshes what agents see (`POST /api/mcp-servers/{id}/test`).
    pub fn settings_test_mcp(&mut self, id: &str) {
        if matches!(self.settings.mcp.tests.get(id), Some(McpTestState::Running)) {
            return;
        }
        if self.conn == ConnState::Demo {
            let Some(server) = self.settings.mcp.servers.iter().find(|s| s.id == id) else {
                return;
            };
            let result = if server.enabled {
                let stem = server.name.to_lowercase().replace(' ', "_");
                McpTestResult {
                    ok: true,
                    tools: ["search", "get", "list"]
                        .iter()
                        .map(|t| format!("{stem}_{t}"))
                        .collect(),
                    error: None,
                }
            } else {
                McpTestResult {
                    ok: false,
                    tools: Vec::new(),
                    error: Some("Server is turned off".into()),
                }
            };
            self.settings
                .mcp
                .tests
                .insert(id.to_owned(), McpTestState::Done(result));
            return;
        }
        if self.conn != ConnState::Live {
            self.settings.error = Some("Not connected, so nothing was tested.".into());
            return;
        }
        let pin = self.settings.host.pin();
        self.settings.error = None;
        let Some(path) = self.mcp_pinned_path(&pin, &mcp_test_path(id)) else {
            return;
        };
        self.settings
            .mcp
            .tests
            .insert(id.to_owned(), McpTestState::Running);
        self.settings_send(mcp_test_command(&self.settings.host, id, path));
    }

    /// Turn a server on or off. Saving replaces the whole record, secrets included, and
    /// Settings doesn't keep them, so the save waits on a fresh read of the pinned host's
    /// servers (`settings:mcp:toggle_read:{token}`) and sends that record back with only
    /// `enabled` changed: never stale or blank secrets.
    pub fn settings_toggle_mcp(&mut self, id: &str) {
        if self.settings.mcp.busy(id) {
            return;
        }
        let Some(enabled) = self
            .settings
            .mcp
            .servers
            .iter()
            .find(|s| s.id == id)
            .map(|s| !s.enabled)
        else {
            return;
        };
        if self.conn == ConnState::Demo {
            if let Some(server) = self.settings.mcp.servers.iter_mut().find(|s| s.id == id) {
                server.enabled = enabled;
            }
            return;
        }
        if self.conn != ConnState::Live {
            self.settings.error = Some("Not connected, so nothing was changed.".into());
            return;
        }
        let pin = self.settings.host.pin();
        self.settings.error = None;
        let Some(path) = self.mcp_pinned_path(&pin, "/api/mcp-servers") else {
            return;
        };
        if let Some(server) = self.settings.mcp.servers.iter_mut().find(|s| s.id == id) {
            server.enabled = enabled;
        }
        let token = uuid::new_v4().to_string();
        self.settings.mcp.busy.insert(id.to_owned());
        self.settings.mcp.pending_toggles.insert(
            token.clone(),
            PendingToggle {
                id: id.to_owned(),
                enabled,
                pin,
            },
        );
        self.settings_send(NetCommand::HttpGet {
            id: self
                .settings
                .host
                .fence(&format!("settings:mcp:toggle_read:{token}")),
            path,
        });
    }

    /// A freshly read server saved back with only `enabled` changed.
    pub(super) fn toggled_save(server: McpServerView, enabled: bool) -> SaveMcpServer {
        SaveMcpServer {
            id: Some(server.id),
            name: server.name,
            enabled,
            delivery: server.delivery,
            transport: Self::save_transport(&server.transport),
        }
    }

    pub(super) fn save_transport(transport: &McpTransport) -> SaveMcpTransport {
        match transport.clone() {
            McpTransport::Stdio { command, args, env } => {
                SaveMcpTransport::Stdio { command, args, env }
            }
            McpTransport::Http {
                url,
                headers,
                auth,
                oauth_client_id,
                oauth_client_secret,
                oauth_scopes,
            } => SaveMcpTransport::Http {
                url,
                headers,
                auth,
                oauth_client_id,
                oauth_client_secret,
                oauth_scopes,
            },
        }
    }

    // ── Editor ─────────────────────────────────────────────────────────────

    pub fn settings_add_mcp(&mut self) {
        self.settings.mcp.editor = Some(McpEditor::new(self.settings.host.pin()));
    }

    pub fn settings_edit_mcp(&mut self, id: &str) {
        let Some(server) = self
            .settings
            .mcp
            .servers
            .iter()
            .find(|s| s.id == id)
            .cloned()
        else {
            return;
        };
        if self.conn == ConnState::Demo {
            let pin = self.settings.host.pin();
            let mut editor = McpEditor::new(pin);
            fill_editor_from_server(&mut editor, &server);
            self.settings.mcp.editor = Some(editor);
            return;
        }
        if self.conn != ConnState::Live {
            self.settings.error = Some("Reconnect before editing this server.".into());
            return;
        }
        let pin = self.settings.host.pin();
        self.settings.error = None;
        let Some(path) = self.mcp_pinned_path(&pin, "/api/mcp-servers") else {
            return;
        };
        let token = uuid::new_v4().to_string();
        let mut editor = McpEditor::new(pin);
        editor.original = Some(redact_mcp(server));
        editor.loaded = false;
        editor.loading = true;
        editor.pending = Some(PendingEdit::Loading {
            token: token.clone(),
        });
        self.settings.mcp.editor = Some(editor);
        self.settings_send(NetCommand::HttpGet {
            id: self
                .settings
                .host
                .fence(&format!("settings:mcp:edit_load:{token}")),
            path,
        });
    }

    pub fn settings_mcp_editor_set_kind(&mut self, kind: McpKind) {
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            if ed.busy || ed.loading {
                return;
            }
            ed.kind = kind;
            ed.destination_confirmed = false;
            ed.destination_review = None;
            ed.error = None;
        }
    }

    pub fn settings_mcp_editor_set_auth(&mut self, value: &str) {
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            if ed.busy || ed.loading {
                return;
            }
            ed.auth = if value == "none" {
                McpAuth::None
            } else {
                McpAuth::Oauth
            };
            ed.destination_confirmed = false;
            ed.destination_review = None;
            ed.error = None;
        }
    }

    pub fn settings_mcp_editor_set_delivery(&mut self, delivery: McpDelivery) {
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            if ed.busy || ed.loading {
                return;
            }
            ed.delivery = delivery;
            ed.error = None;
        }
    }

    pub fn settings_mcp_editor_toggle_enabled(&mut self) {
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            if ed.busy || ed.loading {
                return;
            }
            ed.enabled = !ed.enabled;
            ed.error = None;
        }
    }

    pub fn settings_mcp_editor_toggle_advanced(&mut self) {
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            ed.advanced_open = !ed.advanced_open;
        }
    }

    pub fn settings_mcp_editor_add_header(&mut self) {
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            if !ed.busy && !ed.loading {
                ed.headers.push(KeyValueField::empty());
                ed.destination_confirmed = false;
                ed.destination_review = None;
                ed.error = None;
            }
        }
    }

    pub fn settings_mcp_editor_remove_header(&mut self, index: usize) {
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            if !ed.busy && !ed.loading && index < ed.headers.len() {
                ed.headers.remove(index);
                ed.destination_confirmed = false;
                ed.destination_review = None;
                ed.error = None;
            }
        }
    }

    pub fn settings_mcp_editor_add_env(&mut self) {
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            if !ed.busy && !ed.loading {
                ed.env.push(KeyValueField::empty());
                ed.destination_confirmed = false;
                ed.destination_review = None;
                ed.error = None;
            }
        }
    }

    pub fn settings_mcp_editor_remove_env(&mut self, index: usize) {
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            if !ed.busy && !ed.loading && index < ed.env.len() {
                ed.env.remove(index);
                ed.destination_confirmed = false;
                ed.destination_review = None;
                ed.error = None;
            }
        }
    }

    pub fn settings_mcp_editor_cancel_destination_review(&mut self) {
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            ed.destination_review = None;
            ed.error = None;
        }
    }

    /// Resolve the destination-change review: remove the credentials or keep them explicitly.
    pub fn settings_mcp_editor_resolve_destination(&mut self, remove: bool) {
        let Some(ed) = self.settings.mcp.editor.as_mut() else {
            return;
        };
        if ed.destination_review.is_none() || ed.busy || ed.loading || !ed.loaded {
            return;
        }
        if remove {
            ed.clear_credentials();
        }
        ed.destination_review = None;
        ed.destination_confirmed = true;
        ed.error = None;
        self.settings_apply_mcp_editor();
    }

    pub fn settings_apply_mcp_editor(&mut self) {
        let Some(ed) = self.settings.mcp.editor.as_ref() else {
            return;
        };
        if ed.loading || !ed.loaded || ed.busy || ed.destination_review.is_some() {
            return;
        }
        if let Err(error) = validate_editor(ed) {
            if let Some(ed) = self.settings.mcp.editor.as_mut() {
                ed.error = Some(error);
            }
            return;
        }
        if self.conn == ConnState::Demo {
            self.settings_mcp_editor_apply_demo();
            return;
        }
        if self.conn != ConnState::Live {
            if let Some(ed) = self.settings.mcp.editor.as_mut() {
                ed.error = Some("Reconnect before editing this server.".into());
            }
            return;
        }

        let (original, pin) = {
            let ed = self.settings.mcp.editor.as_ref().expect("mcp editor");
            (ed.original.clone(), ed.pin.clone())
        };
        let destination_changed = original.as_ref().is_some_and(|original| {
            view_destination(&original.transport) != editor_destination(ed)
        });
        if destination_changed {
            let ed = self.settings.mcp.editor.as_ref().expect("mcp editor");
            if !ed.destination_confirmed {
                let old = ed.original_credentials.clone();
                let current = current_credentials(ed);
                if old.has_any() || current.has_any() {
                    let review = DestinationReview {
                        old: old.describe().unwrap_or_else(|| "none".into()),
                        current: current.describe().unwrap_or_else(|| "none".into()),
                    };
                    if let Some(ed) = self.settings.mcp.editor.as_mut() {
                        ed.destination_review = Some(review);
                        ed.error = None;
                    }
                    return;
                }
            }
        }

        let payload = {
            let ed = self.settings.mcp.editor.as_ref().expect("mcp editor");
            editor_payload(ed)
        };
        let Some(path) = self.mcp_pinned_path(&pin, "/api/mcp-servers") else {
            self.settings.mcp.editor = None;
            return;
        };
        if original.is_some() {
            let token = uuid::new_v4().to_string();
            if let Some(ed) = self.settings.mcp.editor.as_mut() {
                ed.pending = Some(PendingEdit::VerifySave {
                    token: token.clone(),
                    payload,
                });
                ed.busy = true;
                ed.error = None;
            }
            self.settings_send(NetCommand::HttpGet {
                id: self
                    .settings
                    .host
                    .fence(&format!("settings:mcp:edit_verify:{token}")),
                path,
            });
        } else {
            let token = uuid::new_v4().to_string();
            if let Some(ed) = self.settings.mcp.editor.as_mut() {
                ed.pending = Some(PendingEdit::Submitting {
                    token: token.clone(),
                });
                ed.busy = true;
                ed.error = None;
            }
            self.settings.mcp.pending_edit_save = Some(PendingEditSave {
                token: token.clone(),
            });
            self.settings_send(NetCommand::HttpPost {
                id: self
                    .settings
                    .host
                    .fence(&format!("settings:mcp:edit_save:{token}")),
                path,
                body: serde_json::to_value(&payload).ok(),
            });
        }
    }

    fn settings_mcp_editor_apply_demo(&mut self) {
        let Some(ed) = self.settings.mcp.editor.as_ref() else {
            return;
        };
        let name = ed.name.text.trim().to_owned();
        let delivery = ed.delivery;
        let enabled = ed.enabled;
        let transport = editor_view_transport(ed);
        let original = ed.original.as_ref().map(|server| server.id.clone());
        if let Some(id) = original {
            if let Some(server) = self.settings.mcp.servers.iter_mut().find(|s| s.id == id) {
                server.name = name;
                server.delivery = delivery;
                server.enabled = enabled;
                server.transport = transport;
            }
        } else {
            let id = format!("mcp_{}", uuid::new_v4());
            self.settings.mcp.servers.push(McpServerView {
                id,
                name,
                enabled,
                delivery,
                transport,
                override_count: 0,
                created_at: String::new(),
                updated_at: String::new(),
                sign_in: None,
            });
        }
        self.settings.mcp.editor = None;
    }

    // ── Import, OAuth lifecycle, delete ────────────────────────────────────

    pub fn mcp_import(&mut self) {
        if self.settings.mcp.import_busy {
            return;
        }
        if self.conn == ConnState::Demo {
            self.settings.mcp.import_result = Some(McpImportResult::default());
            return;
        }
        if self.conn != ConnState::Live {
            self.settings.error = Some("Not connected, so nothing was imported.".into());
            return;
        }
        let pin = self.settings.host.pin();
        self.settings.error = None;
        let Some(path) = self.mcp_pinned_path(&pin, "/api/mcp-servers/import") else {
            return;
        };
        let token = uuid::new_v4().to_string();
        self.settings.mcp.import_busy = true;
        self.settings.mcp.import_token = Some(token.clone());
        self.settings_send(NetCommand::HttpPost {
            id: self
                .settings
                .host
                .fence(&format!("settings:mcp:import:{token}")),
            path,
            body: Some(json!({})),
        });
    }

    pub fn mcp_dismiss_import_result(&mut self) {
        self.settings.mcp.import_result = None;
    }

    fn mcp_begin_action(
        &mut self,
        id: &str,
        kind: ServerActionKind,
        op: &str,
        path: &str,
        method: McpMethod,
    ) -> bool {
        if self.settings.mcp.busy(id) {
            return false;
        }
        if self.conn != ConnState::Live {
            self.settings.error = Some(if self.conn == ConnState::Demo {
                "Connect to a host to manage sign-in.".into()
            } else {
                "Not connected, so nothing was changed.".into()
            });
            return false;
        }
        let pin = self.settings.host.pin();
        self.settings.error = None;
        let Some(path) = self.mcp_pinned_path(&pin, path) else {
            return false;
        };
        let token = uuid::new_v4().to_string();
        self.settings.mcp.busy.insert(id.to_owned());
        self.settings.mcp.pending_actions.insert(
            token.clone(),
            PendingAction {
                id: id.to_owned(),
                kind,
            },
        );
        let fence_id = self
            .settings
            .host
            .fence(&format!("settings:mcp:{op}:{token}"));
        self.settings_send(match method {
            McpMethod::Post { body } => NetCommand::HttpPost {
                id: fence_id,
                path,
                body: Some(body),
            },
            McpMethod::Delete => NetCommand::HttpDelete { id: fence_id, path },
        });
        true
    }

    pub fn mcp_start_sign_in(&mut self, id: &str, via: McpSignInVia) {
        let path = format!("/api/mcp-servers/{}/sign-in", url_encode_component(id));
        let body = serde_json::to_value(StartMcpSignIn { via }).unwrap_or_else(|_| json!({}));
        self.mcp_begin_action(
            id,
            ServerActionKind::SignIn,
            "sign_in",
            &path,
            McpMethod::Post { body },
        );
    }

    pub fn mcp_cancel_sign_in(&mut self, id: &str) {
        let path = format!("/api/mcp-servers/{}/sign-in", url_encode_component(id));
        self.mcp_begin_action(
            id,
            ServerActionKind::CancelSignIn,
            "cancel_sign_in",
            &path,
            McpMethod::Delete,
        );
    }

    pub fn mcp_sign_out(&mut self, id: &str) {
        let path = format!("/api/mcp-servers/{}/sign-out", url_encode_component(id));
        self.mcp_begin_action(
            id,
            ServerActionKind::SignOut,
            "sign_out",
            &path,
            McpMethod::Post { body: json!({}) },
        );
    }

    pub fn mcp_complete_sign_in(&mut self, id: &str) {
        let url = self
            .settings
            .mcp
            .pasted
            .get(id)
            .map(|edit| edit.text.trim().to_owned())
            .unwrap_or_default();
        if url.is_empty() {
            return;
        }
        let path = "/api/mcp-sign-in/complete";
        let body = serde_json::to_value(McpCallbackUrl { url }).unwrap_or_else(|_| json!({}));
        self.mcp_begin_action(
            id,
            ServerActionKind::CompleteSignIn,
            "complete_sign_in",
            path,
            McpMethod::Post { body },
        );
    }

    /// Open the pending sign-in page again. Uses the redacted open path because the URL carries
    /// OAuth state.
    pub fn mcp_open_sign_in_page(&mut self, id: &str, tx: &mut rune::Tx) {
        let Some(url) = self
            .settings
            .mcp
            .servers
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| s.sign_in.as_ref())
            .and_then(|state| state.pending.as_ref())
            .map(|pending| pending.authorization_url.clone())
        else {
            return;
        };
        if url.is_empty() {
            return;
        }
        if let Err(error) = tx.open_url_redacted(&url) {
            self.settings.error = Some(format!("Could not open the sign-in page: {error}"));
        }
    }

    pub(super) fn mcp_delete(&mut self, id: String, pin: HostPin) {
        let path = format!("/api/mcp-servers/{}", url_encode_component(&id));
        if self.conn != ConnState::Live {
            self.settings.error = Some(if self.conn == ConnState::Demo {
                "Connect to a host to delete MCP servers.".into()
            } else {
                "Not connected, so nothing was changed.".into()
            });
            return;
        }
        let Some(path) = self.mcp_pinned_path(&pin, &path) else {
            return;
        };
        self.settings.error = None;
        let token = uuid::new_v4().to_string();
        self.settings.mcp.servers.retain(|s| s.id != id);
        self.settings.mcp.busy.insert(id.clone());
        self.settings.mcp.pending_actions.insert(
            token.clone(),
            PendingAction {
                id,
                kind: ServerActionKind::Delete,
            },
        );
        self.settings_send(NetCommand::HttpDelete {
            id: self
                .settings
                .host
                .fence(&format!("settings:mcp:delete:{token}")),
            path,
        });
    }

    // ── Tool permissions ───────────────────────────────────────────────────

    pub fn mcp_open_permissions(&mut self, server_key: &str, server_name: &str) {
        let pin = self.settings.host.pin();
        let mut permissions = McpPermissions {
            server_key: server_key.to_owned(),
            server_name: server_name.to_owned(),
            tools: Vec::new(),
            filter: TextEdit::new(""),
            loading: false,
            error: None,
            saving: None,
            selects: HashMap::new(),
            load_token: None,
            pin,
        };
        if self.conn == ConnState::Demo {
            self.settings.mcp.permissions = Some(permissions);
            return;
        }
        if self.conn != ConnState::Live {
            self.settings.error = Some("Not connected, so nothing was loaded.".into());
            return;
        }
        self.settings.error = None;
        let path = format!(
            "/api/mcp-servers/{}/tools",
            url_encode_component(server_key)
        );
        let Some(path) = self.mcp_pinned_path(&permissions.pin, &path) else {
            return;
        };
        let token = uuid::new_v4().to_string();
        permissions.loading = true;
        permissions.load_token = Some(token.clone());
        self.settings.mcp.permissions = Some(permissions);
        self.settings_send(NetCommand::HttpGet {
            id: self
                .settings
                .host
                .fence(&format!("settings:mcp:perm_load:{token}")),
            path,
        });
    }

    pub fn mcp_close_permissions(&mut self) {
        self.settings.mcp.permissions = None;
    }

    pub fn mcp_refresh_permissions(&mut self) {
        let Some(permissions) = self.settings.mcp.permissions.as_ref() else {
            return;
        };
        if permissions.server_key == "patterm" || permissions.loading {
            return;
        }
        let key = permissions.server_key.clone();
        let pin = permissions.pin.clone();
        if self.conn != ConnState::Live {
            self.settings.error = Some("Not connected, so nothing was changed.".into());
            return;
        }
        let path = format!(
            "/api/mcp-servers/{}/tools?refresh=true",
            url_encode_component(&key)
        );
        let Some(path) = self.mcp_pinned_path(&pin, &path) else {
            return;
        };
        let token = uuid::new_v4().to_string();
        if let Some(permissions) = self.settings.mcp.permissions.as_mut() {
            permissions.loading = true;
            permissions.error = None;
            permissions.load_token = Some(token.clone());
        }
        self.settings_send(NetCommand::HttpGet {
            id: self
                .settings
                .host
                .fence(&format!("settings:mcp:perm_load:{token}")),
            path,
        });
    }

    /// Set a tool's code-mode policy from the select value (`default` clears the override).
    pub fn mcp_set_tool_policy(&mut self, tool_name: &str, value: &str) {
        let policy = match value {
            "allow" => Some(McpToolPolicy::Allow),
            "ask" => Some(McpToolPolicy::Ask),
            "deny" => Some(McpToolPolicy::Deny),
            _ => None,
        };
        let Some(permissions) = self.settings.mcp.permissions.as_ref() else {
            return;
        };
        if permissions.saving.is_some() {
            return;
        }
        let Some(current) = permissions
            .tools
            .iter()
            .find(|tool| tool.name == tool_name)
            .map(|tool| tool.override_policy)
        else {
            return;
        };
        if current == policy {
            return;
        }
        let key = permissions.server_key.clone();
        let pin = permissions.pin.clone();
        if self.conn == ConnState::Demo {
            if let Some(permissions) = self.settings.mcp.permissions.as_mut() {
                if let Some(tool) = permissions.tools.iter_mut().find(|t| t.name == tool_name) {
                    tool.override_policy = policy;
                    tool.effective_policy = policy.unwrap_or(tool.default_policy);
                }
            }
            return;
        }
        if self.conn != ConnState::Live {
            self.settings.error = Some("Not connected, so nothing was changed.".into());
            return;
        }
        let path = format!("/api/mcp-servers/{}/tools", url_encode_component(&key));
        let Some(path) = self.mcp_pinned_path(&pin, &path) else {
            return;
        };
        let token = uuid::new_v4().to_string();
        if let Some(permissions) = self.settings.mcp.permissions.as_mut() {
            permissions.saving = Some(tool_name.to_owned());
            permissions.error = None;
        }
        self.settings.mcp.pending_perm_sets.push(PendingPermSet {
            token: token.clone(),
            server_key: key,
            tool_name: tool_name.to_owned(),
            policy,
        });
        let body = serde_json::to_value(SetMcpToolPermission {
            tool_name: tool_name.to_owned(),
            policy,
        })
        .ok();
        self.settings_send(NetCommand::HttpPut {
            id: self
                .settings
                .host
                .fence(&format!("settings:mcp:perm_set:{token}")),
            path,
            body,
        });
    }

    // ── Replies ─────────────────────────────────────────────────────────────

    pub(super) fn mcp_on_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if let Some(rest) = kind.strip_prefix("mcp_test:") {
            let parsed = result
                .filter(|_| ok)
                .and_then(|v| serde_json::from_value::<McpTestResult>(v).ok());
            let outcome = parsed.unwrap_or_else(|| McpTestResult {
                ok: false,
                tools: Vec::new(),
                error: Some(error.unwrap_or_else(|| "Could not connect".into())),
            });
            self.settings
                .mcp
                .tests
                .insert(rest.to_owned(), McpTestState::Done(outcome));
            return;
        }
        let Some(rest) = kind.strip_prefix("mcp:") else {
            return;
        };
        if let Some(seq_text) = rest.strip_prefix("list:") {
            let Ok(seq) = seq_text.parse::<u64>() else {
                return;
            };
            if self.settings.mcp.list_seq != seq {
                return;
            }
            self.settings.mcp.list_in_flight = None;
            self.settings.mcp.loaded = true;
            if !ok {
                self.settings.error =
                    Some(error.unwrap_or_else(|| "Settings request failed".into()));
                self.settings.loaded = false;
                return;
            }
            match result.and_then(|v| serde_json::from_value::<McpServerList>(v).ok()) {
                Some(list) => {
                    self.settings.mcp.servers = list.servers.into_iter().map(redact_mcp).collect();
                    self.settings.mcp.patterm_override_count = list.patterm_override_count;
                    self.settings.mcp.redirect = list.redirect;
                }
                None => {
                    self.settings.error = Some("Could not read the MCP server list.".into());
                    self.settings.loaded = false;
                }
            }
            return;
        }
        if let Some(token) = rest.strip_prefix("edit_load:") {
            self.mcp_reply_edit_load(token, ok, result, error);
            return;
        }
        if let Some(token) = rest.strip_prefix("edit_verify:") {
            self.mcp_reply_edit_verify(token, ok, result, error);
            return;
        }
        if let Some(token) = rest.strip_prefix("edit_save:") {
            self.mcp_reply_edit_save(token, ok, result, error);
            return;
        }
        if let Some(token) = rest.strip_prefix("toggle_read:") {
            self.mcp_reply_toggle_read(token, ok, result, error);
            return;
        }
        if let Some(token) = rest.strip_prefix("toggle_save:") {
            self.mcp_reply_toggle_save(token, ok, result, error);
            return;
        }
        if let Some(token) = rest.strip_prefix("import:") {
            self.mcp_reply_import(token, ok, result, error);
            return;
        }
        for (op, expected) in [
            ("sign_in:", ServerActionKind::SignIn),
            ("sign_out:", ServerActionKind::SignOut),
            ("cancel_sign_in:", ServerActionKind::CancelSignIn),
            ("complete_sign_in:", ServerActionKind::CompleteSignIn),
            ("delete:", ServerActionKind::Delete),
        ] {
            if let Some(token) = rest.strip_prefix(op) {
                self.mcp_reply_action(token, expected, ok, result, error);
                return;
            }
        }
        if let Some(token) = rest.strip_prefix("perm_load:") {
            self.mcp_reply_perm_load(token, ok, result, error);
            return;
        }
        if let Some(token) = rest.strip_prefix("perm_set:") {
            self.mcp_reply_perm_set(token, ok, error);
            return;
        }
        if let Some(token) = rest.strip_prefix("callback_paste:") {
            self.mcp_reply_callback_paste(token, ok, result, error);
        }
    }

    fn mcp_reply_callback_paste(
        &mut self,
        token: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if !self.settings.mcp.pending_callback_pastes.remove(token) {
            return;
        }
        if !ok {
            let _ = error;
            self.mcp_callback_paste_unconfirmed();
            return;
        }
        match result.and_then(|value| serde_json::from_value::<McpCallbackPaste>(value).ok()) {
            Some(McpCallbackPaste {
                handled: true,
                name,
            }) => {
                let label = match name.filter(|name| !name.is_empty()) {
                    Some(name) => format!("Signed in to {name}"),
                    None => "Signed in to the MCP server".into(),
                };
                self.shell.feedback = Some((Feedback::Notice(label), None));
                if self.settings.host.selected().is_none() {
                    self.mcp_reload_list();
                }
            }
            Some(McpCallbackPaste { handled: false, .. }) => {
                self.shell.feedback = Some((
                    Feedback::ActionFailed(
                        "This host didn't recognise that MCP sign-in address. Open Settings → MCP servers and paste it into the server's sign-in field there."
                            .into(),
                    ),
                    None,
                ));
            }
            None => {
                self.shell.feedback = Some((
                    Feedback::ActionFailed(
                        "Couldn't read the pasted MCP sign-in result. Paste the address into the server's sign-in field in Settings → MCP servers."
                            .into(),
                    ),
                    None,
                ));
            }
        }
    }

    fn mcp_reply_edit_load(
        &mut self,
        token: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let matches = self.settings.mcp.editor.as_ref().is_some_and(
            |ed| matches!(&ed.pending, Some(PendingEdit::Loading { token: t }) if t == token),
        );
        if !matches {
            return;
        }
        if !ok {
            if let Some(ed) = self.settings.mcp.editor.as_mut() {
                ed.loading = false;
                ed.loaded = false;
                ed.pending = None;
                ed.error = Some(error.unwrap_or_else(|| "Could not load this server.".into()));
            }
            return;
        }
        let list = result.and_then(|v| serde_json::from_value::<McpServerList>(v).ok());
        let Some(list) = list else {
            if let Some(ed) = self.settings.mcp.editor.as_mut() {
                ed.loading = false;
                ed.loaded = false;
                ed.pending = None;
                ed.error = Some("Could not read the MCP server list.".into());
            }
            return;
        };
        let id = self
            .settings
            .mcp
            .editor
            .as_ref()
            .and_then(|ed| ed.original.as_ref())
            .map(|server| server.id.clone());
        let server = id.and_then(|id| list.servers.into_iter().find(|s| s.id == id));
        match server {
            Some(server) => {
                if let Some(ed) = self.settings.mcp.editor.as_mut() {
                    fill_editor_from_server(ed, &server);
                }
            }
            None => {
                if let Some(ed) = self.settings.mcp.editor.as_mut() {
                    ed.loading = false;
                    ed.loaded = false;
                    ed.pending = None;
                    ed.error = Some("That server is gone; nothing was changed.".into());
                }
                self.mcp_reload_list();
            }
        }
    }

    fn mcp_reply_edit_verify(
        &mut self,
        token: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let payload = self
            .settings
            .mcp
            .editor
            .as_ref()
            .and_then(|ed| match &ed.pending {
                Some(PendingEdit::VerifySave { token: t, payload }) if t == token => {
                    Some(payload.clone())
                }
                _ => None,
            });
        let Some(payload) = payload else {
            return;
        };
        let fail = |this: &mut Self, message: String, reload: bool| {
            if let Some(ed) = this.settings.mcp.editor.as_mut() {
                ed.busy = false;
                ed.pending = None;
                ed.error = Some(message);
            }
            if reload {
                this.mcp_reload_list();
            }
        };
        if !ok {
            fail(
                self,
                error
                    .unwrap_or_else(|| "Could not reload this server. Nothing was changed.".into()),
                false,
            );
            return;
        }
        let Some(list) = result.and_then(|v| serde_json::from_value::<McpServerList>(v).ok())
        else {
            fail(
                self,
                "Could not read the MCP server list. Nothing was changed.".into(),
                false,
            );
            return;
        };
        let (server_id, pin) = {
            let Some(ed) = self.settings.mcp.editor.as_ref() else {
                return;
            };
            (
                ed.original.as_ref().map(|server| server.id.clone()),
                ed.pin.clone(),
            )
        };
        let server = server_id.and_then(|id| list.servers.into_iter().find(|s| s.id == id));
        let Some(server) = server else {
            fail(
                self,
                "Could not reload this server. Nothing was changed.".into(),
                true,
            );
            return;
        };
        let fresh = redact_mcp(server.clone());
        let matches_original = self
            .settings
            .mcp
            .editor
            .as_ref()
            .and_then(|ed| ed.original.as_ref())
            .is_some_and(|original| *original == fresh);
        if !matches_original {
            fail(
                self,
                "The server changed elsewhere. Reload it before editing.".into(),
                true,
            );
            return;
        }
        let unchanged_form = self
            .settings
            .mcp
            .editor
            .as_ref()
            .is_some_and(|ed| editor_payload(ed) == payload);
        if !unchanged_form {
            fail(
                self,
                "The form changed while saving. Review your edits and save again.".into(),
                false,
            );
            return;
        }
        let Some(path) = self.mcp_pinned_path(&pin, "/api/mcp-servers") else {
            self.settings.mcp.editor = None;
            return;
        };
        let post_token = uuid::new_v4().to_string();
        if let Some(ed) = self.settings.mcp.editor.as_mut() {
            ed.pending = Some(PendingEdit::Submitting {
                token: post_token.clone(),
            });
        }
        self.settings.mcp.pending_edit_save = Some(PendingEditSave {
            token: post_token.clone(),
        });
        self.settings_send(NetCommand::HttpPost {
            id: self
                .settings
                .host
                .fence(&format!("settings:mcp:edit_save:{post_token}")),
            path,
            body: serde_json::to_value(&payload).ok(),
        });
    }

    fn mcp_reply_edit_save(
        &mut self,
        token: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(pending) = self.settings.mcp.pending_edit_save.take() else {
            return;
        };
        if pending.token != token {
            self.settings.mcp.pending_edit_save = Some(pending);
            return;
        }
        let editor_matches = self.settings.mcp.editor.as_ref().is_some_and(
            |ed| matches!(&ed.pending, Some(PendingEdit::Submitting { token: t }) if t == token),
        );
        if ok
            && let Some(view) = result.and_then(|v| serde_json::from_value::<McpServerView>(v).ok())
        {
            let view = redact_mcp(view);
            if let Some(slot) = self
                .settings
                .mcp
                .servers
                .iter_mut()
                .find(|s| s.id == view.id)
            {
                *slot = view;
            } else {
                self.settings
                    .mcp
                    .servers
                    .retain(|s| !s.id.starts_with("pending_"));
                self.settings.mcp.servers.push(view);
            }
            if editor_matches {
                self.settings.mcp.editor = None;
            }
            self.shell.feedback = Some((Feedback::Saved, None));
            self.mcp_reload_list();
            return;
        }
        let message = if ok {
            "Could not read the saved MCP server.".into()
        } else {
            error.unwrap_or_else(|| "Settings request failed".into())
        };
        if editor_matches {
            if let Some(ed) = self.settings.mcp.editor.as_mut() {
                ed.busy = false;
                ed.pending = None;
                ed.error = Some(message);
            }
        } else {
            self.settings.error = Some(message);
        }
    }

    fn mcp_reply_toggle_read(
        &mut self,
        token: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(pending) = self.settings.mcp.pending_toggles.get(token) else {
            return;
        };
        let id = pending.id.clone();
        let enabled = pending.enabled;
        let pin = pending.pin.clone();
        let finish_error = |this: &mut Self, message: String, reload: bool| {
            this.settings.mcp.pending_toggles.remove(token);
            this.settings.mcp.busy.remove(&id);
            this.settings.error = Some(message);
            if reload {
                this.mcp_reload_list();
            }
        };
        if !ok {
            finish_error(
                self,
                error.unwrap_or_else(|| "Settings request failed".into()),
                true,
            );
            return;
        }
        let Some(list) = result.and_then(|v| serde_json::from_value::<McpServerList>(v).ok())
        else {
            finish_error(self, "Could not read the MCP server list.".into(), false);
            return;
        };
        let Some(server) = list.servers.into_iter().find(|s| s.id == id) else {
            finish_error(
                self,
                "That server is gone; nothing was changed.".into(),
                true,
            );
            return;
        };
        let Some(path) = self.mcp_pinned_path(&pin, "/api/mcp-servers") else {
            self.settings.mcp.pending_toggles.remove(token);
            self.settings.mcp.busy.remove(&id);
            return;
        };
        let save = Self::toggled_save(server, enabled);
        self.settings_send(NetCommand::HttpPost {
            id: self
                .settings
                .host
                .fence(&format!("settings:mcp:toggle_save:{token}")),
            path,
            body: serde_json::to_value(save).ok(),
        });
    }

    fn mcp_reply_toggle_save(
        &mut self,
        token: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(pending) = self.settings.mcp.pending_toggles.remove(token) else {
            return;
        };
        self.settings.mcp.busy.remove(&pending.id);
        if !ok {
            self.settings.error = Some(error.unwrap_or_else(|| "Settings request failed".into()));
            self.mcp_reload_list();
            return;
        }
        match result.and_then(|v| serde_json::from_value::<McpServerView>(v).ok()) {
            Some(view) => {
                let view = redact_mcp(view);
                if let Some(slot) = self
                    .settings
                    .mcp
                    .servers
                    .iter_mut()
                    .find(|s| s.id == view.id)
                {
                    *slot = view;
                }
                self.shell.feedback = Some((Feedback::Saved, None));
                self.mcp_reload_list();
            }
            None => {
                self.settings.error = Some("Could not read the saved MCP server.".into());
                self.mcp_reload_list();
            }
        }
    }

    fn mcp_reply_import(
        &mut self,
        token: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if self.settings.mcp.import_token.as_deref() != Some(token) {
            return;
        }
        self.settings.mcp.import_token = None;
        self.settings.mcp.import_busy = false;
        if !ok {
            self.settings.error = Some(error.unwrap_or_else(|| "Settings request failed".into()));
            return;
        }
        match result.and_then(|v| serde_json::from_value::<McpImportResult>(v).ok()) {
            Some(imported) => {
                self.settings.mcp.import_result = Some(imported);
                self.mcp_reload_list();
            }
            None => {
                self.settings.error = Some("Could not read the import result.".into());
            }
        }
    }

    fn mcp_reply_action(
        &mut self,
        token: &str,
        expected: ServerActionKind,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(pending) = self.settings.mcp.pending_actions.get(token) else {
            return;
        };
        if !matches!(
            (pending.kind, expected),
            (ServerActionKind::SignIn, ServerActionKind::SignIn)
                | (ServerActionKind::SignOut, ServerActionKind::SignOut)
                | (
                    ServerActionKind::CancelSignIn,
                    ServerActionKind::CancelSignIn
                )
                | (
                    ServerActionKind::CompleteSignIn,
                    ServerActionKind::CompleteSignIn
                )
                | (ServerActionKind::Delete, ServerActionKind::Delete)
        ) {
            return;
        }
        let Some(pending) = self.settings.mcp.pending_actions.remove(token) else {
            return;
        };
        self.settings.mcp.busy.remove(&pending.id);
        if !ok {
            self.settings.error = Some(error.unwrap_or_else(|| "Settings request failed".into()));
            if matches!(pending.kind, ServerActionKind::Delete) {
                self.mcp_reload_list();
            }
            return;
        }
        match pending.kind {
            ServerActionKind::SignIn => {
                match result.and_then(|v| serde_json::from_value::<McpSignInStart>(v).ok()) {
                    Some(started) => {
                        if self.tab == Tab::Settings && let Some(url) = started.authorization_url.filter(|url| !url.is_empty()) {
                            self.settings.mcp.actions.push(McpAction::OpenUrl(url));
                        }
                        self.mcp_reload_list();
                    }
                    None => {
                        self.settings.error = Some("Could not start sign-in.".into());
                    }
                }
            }
            ServerActionKind::SignOut | ServerActionKind::CancelSignIn => {
                if matches!(pending.kind, ServerActionKind::CancelSignIn) {
                    self.settings.mcp.pasted.remove(&pending.id);
                }
                self.mcp_reload_list();
            }
            ServerActionKind::CompleteSignIn => {
                match result.and_then(|v| serde_json::from_value::<McpSignedIn>(v).ok()) {
                    Some(signed_in) => {
                        self.settings.mcp.pasted.remove(&pending.id);
                        self.settings.mcp.pasted.remove(&signed_in.server_id);
                        self.mcp_reload_list();
                    }
                    None => {
                        self.settings.error = Some("Could not complete sign-in.".into());
                    }
                }
            }
            ServerActionKind::Delete => {
                self.settings.mcp.tests.remove(&pending.id);
                self.settings.mcp.pasted.remove(&pending.id);
                if self
                    .settings
                    .mcp
                    .editor
                    .as_ref()
                    .and_then(|ed| ed.original.as_ref())
                    .is_some_and(|server| server.id == pending.id)
                {
                    self.settings.mcp.editor = None;
                }
                if self
                    .settings
                    .mcp
                    .permissions
                    .as_ref()
                    .is_some_and(|p| p.server_key == pending.id)
                {
                    self.settings.mcp.permissions = None;
                }
                self.mcp_reload_list();
            }
        }
    }

    fn mcp_reply_perm_load(
        &mut self,
        token: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(permissions) = self.settings.mcp.permissions.as_mut() else {
            return;
        };
        if permissions.load_token.as_deref() != Some(token) {
            return;
        }
        permissions.load_token = None;
        permissions.loading = false;
        let key = permissions.server_key.clone();
        if !ok {
            permissions.error =
                Some(error.unwrap_or_else(|| "Could not load tool permissions.".into()));
            return;
        }
        let Some(view) = result.and_then(|v| serde_json::from_value::<McpToolPermissions>(v).ok())
        else {
            permissions.error = Some("Could not read tool permissions.".into());
            return;
        };
        if view.server_key != key {
            permissions.error = Some("Tool permissions came back for another server.".into());
            return;
        }
        permissions.tools = view.tools;
        permissions.error = view.error;
        let names: Vec<String> = permissions.tools.iter().map(|t| t.name.clone()).collect();
        for name in names {
            permissions.selects.entry(name).or_default();
        }
    }

    fn mcp_reply_perm_set(&mut self, token: &str, ok: bool, error: Option<String>) {
        let Some(index) = self
            .settings
            .mcp
            .pending_perm_sets
            .iter()
            .position(|pending| pending.token == token)
        else {
            return;
        };
        let pending = self.settings.mcp.pending_perm_sets.remove(index);
        if ok {
            if let Some(permissions) = self.settings.mcp.permissions.as_mut() {
                if permissions.server_key == pending.server_key {
                    if let Some(tool) = permissions
                        .tools
                        .iter_mut()
                        .find(|tool| tool.name == pending.tool_name)
                    {
                        tool.override_policy = pending.policy;
                        tool.effective_policy = pending.policy.unwrap_or(tool.default_policy);
                    }
                    if permissions.saving.as_deref() == Some(pending.tool_name.as_str()) {
                        permissions.saving = None;
                    }
                }
            }
            self.mcp_reload_list();
        } else if let Some(permissions) = self.settings.mcp.permissions.as_mut() {
            if permissions.server_key == pending.server_key {
                permissions.error = Some(error.unwrap_or_else(|| "Settings request failed".into()));
                if permissions.saving.as_deref() == Some(pending.tool_name.as_str()) {
                    permissions.saving = None;
                }
            }
        }
    }
}

enum McpMethod {
    Post { body: Value },
    Delete,
}
