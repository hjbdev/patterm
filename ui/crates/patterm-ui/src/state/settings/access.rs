//! Settings › Hosts and Settings › Remote access (`HostSettings.vue` and
//! `ServerAccessSettings.vue`).
//!
//! These pages belong to this host: they are hidden while Settings shows a paired host and
//! every request is pinned to the local host scope. Each request carries a monotonic sequence
//! in a fenced id (`settings:access:{seq}#h{epoch}`), and its reply is accepted only while that
//! sequence is still pending, the host pin still holds and this connection is live. A host
//! switch, leaving Settings or a reconnect/auth change clears pending work and editors, so a
//! late reply can never land on another state and nothing typed is replayed. Password fields
//! are only ever sent in the password-change body; they are cleared on success, cancel, leave,
//! reconnect and sign-out and are never placed in an id or an error message.

use std::collections::HashMap;
use std::time::Duration;

use patterm_protocol::bots::{ASSISTANT_BOT_ID, Bot};
use patterm_protocol::hosts::{HostOverview, PairHost, PairingCode, RenameHost};
use patterm_protocol::remote::{RemoteAccess, RemoteAccessMode, RemoteAccessView};
use patterm_protocol::session::{PasswordChange, PasswordState, ServerSession};
use rune::TextEdit;
use rune_kit::ComboboxState;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::net::NetCommand;
use crate::state::hosts::HostPin;
use crate::state::{AppState, ConnState};

/// The server's host-name rule (`pairing::hosts::HOST_NAME_RULE`), mirrored for the offline demo.
const HOST_NAME_RULE: &str = "Host names use 1–32 lowercase letters, digits, and hyphens, and start and end with a letter or digit.";

/// `GET /api/session`: whether this browser is signed in and whether Tailscale names the origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionState {
    pub password_set: bool,
    pub signed_in: bool,
    pub tailnet: bool,
}

impl From<ServerSession> for SessionState {
    fn from(session: ServerSession) -> Self {
        Self {
            password_set: session.password_set,
            signed_in: session.signed_in,
            tailnet: session.tailnet,
        }
    }
}

/// The one-time pairing code this host shows, with the expiry the server gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingCodeState {
    pub code: String,
    pub expires_at: String,
    pub expires_ms: i64,
}

/// The editable Remote access choice, compared with what the server saved or runs with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteDraft {
    pub mode: RemoteAccessMode,
    pub bind: Option<String>,
    pub owner_login: Option<String>,
}

impl Default for RemoteDraft {
    fn default() -> Self {
        Self {
            mode: RemoteAccessMode::Local,
            bind: None,
            owner_login: None,
        }
    }
}

impl RemoteDraft {
    pub fn from_view(view: &RemoteAccessView) -> Self {
        match &view.saved {
            Some(saved) => Self {
                mode: saved.mode,
                bind: saved.bind.clone(),
                owner_login: saved.owner_login.clone(),
            },
            None => Self {
                mode: view.running.mode,
                bind: None,
                owner_login: None,
            },
        }
    }
}

/// `changed` in `ServerAccessSettings.vue`: only fields belonging to the chosen mode count.
pub fn draft_changed(view: &RemoteAccessView, draft: &RemoteDraft) -> bool {
    let saved = RemoteDraft::from_view(view);
    draft.mode != saved.mode
        || (draft.mode == RemoteAccessMode::Network && draft.bind != saved.bind)
        || (draft.mode == RemoteAccessMode::Tailscale && draft.owner_login != saved.owner_login)
}

/// Whether this browser's origin survives a new mode. Loopback keeps working in every mode.
pub fn leaves_host(host: &str, draft: &RemoteDraft) -> bool {
    if host == "localhost" || host == "127.0.0.1" {
        return false;
    }
    match draft.mode {
        RemoteAccessMode::Tailscale => !host.ends_with(".ts.net"),
        RemoteAccessMode::Network => draft.bind.as_deref() != Some(host),
        RemoteAccessMode::Local => true,
    }
}

/// `MODE_DESCRIPTIONS` from `ServerAccessSettings.vue`.
pub fn mode_description(mode: RemoteAccessMode) -> &'static str {
    match mode {
        RemoteAccessMode::Local => "Only browsers on this machine.",
        RemoteAccessMode::Tailscale => "Your devices on your tailnet, over HTTPS.",
        RemoteAccessMode::Network => {
            "Any device that can reach one of this machine’s addresses, with a password."
        }
    }
}

pub fn mode_index(mode: RemoteAccessMode) -> usize {
    match mode {
        RemoteAccessMode::Local => 0,
        RemoteAccessMode::Tailscale => 1,
        RemoteAccessMode::Network => 2,
    }
}

pub fn mode_from_index(index: usize) -> Option<RemoteAccessMode> {
    match index {
        0 => Some(RemoteAccessMode::Local),
        1 => Some(RemoteAccessMode::Tailscale),
        2 => Some(RemoteAccessMode::Network),
        _ => None,
    }
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// `minutesLeft` in `HostSettings.vue`: at least one minute until the code disappears.
pub fn minutes_left(code: &PairingCodeState, now_ms: i64) -> u32 {
    let left_ms = (code.expires_ms - now_ms).max(0);
    let minutes = (left_ms + 59_999) / 60_000;
    minutes.max(1) as u32
}

/// The absolute origin the browser is using: the page origin in WebAssembly, otherwise the
/// server origin the desktop app connected to.
pub fn page_origin(s: &AppState) -> String {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window() {
        let location = window.location();
        let origin = location.origin().unwrap_or_default();
        if !origin.is_empty() {
            return origin;
        }
    }
    let server = s.server_url.trim();
    if server.is_empty() {
        "http://localhost".into()
    } else {
        crate::net::origin_of(server)
    }
}

/// The host name of the page origin, without a port.
pub fn page_hostname(s: &AppState) -> String {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window() {
        let location = window.location();
        let host = location.hostname().unwrap_or_default();
        if !host.is_empty() {
            return host;
        }
    }
    let origin = page_origin(s);
    let authority = origin
        .split_once("://")
        .map_or(origin.as_str(), |(_, rest)| rest)
        .split('/')
        .next()
        .unwrap_or("");
    if authority.starts_with('[') {
        return authority
            .split_once(']')
            .map_or(authority, |(host, _)| host)
            .trim_start_matches('[')
            .to_owned();
    }
    authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host)
        .to_owned()
}

pub fn leaves_this_browser(s: &AppState, draft: &RemoteDraft) -> bool {
    leaves_host(&page_hostname(s), draft)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AccessOp {
    LoadHosts,
    LoadSession,
    LoadRemote { reset_draft: bool },
    RenameHost,
    CreateCode,
    Pair,
    SaveAssistant { bot_id: String, previous: bool },
    UpdateRemote,
    ChangePassword,
    Logout,
}

pub(crate) struct PendingAccess {
    pub(crate) pin: HostPin,
    pub(crate) op: AccessOp,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedBotsWire {
    #[serde(default)]
    bots: Vec<Bot>,
    #[serde(default)]
    user_name: Option<String>,
    #[serde(default)]
    revision: Option<String>,
}

/// The Hosts and Remote access editors and their in-flight requests.
pub struct AccessState {
    pub(crate) next_seq: u64,
    pub(crate) pending: HashMap<u64, PendingAccess>,

    // Hosts
    pub hosts_error: Option<String>,
    pub host_name: TextEdit,
    host_name_for: Option<String>,
    pub host_name_error: Option<String>,
    pub(crate) host_name_pending: bool,
    pub pairing_open: bool,
    pub pair_url: TextEdit,
    pub pair_code: TextEdit,
    pub pair_error: Option<String>,
    pub(crate) pairing_pending: bool,
    pub code: Option<PairingCodeState>,
    pub(crate) code_pending: bool,
    pub assistant_error: Option<String>,
    pub(crate) assistant_pending: bool,

    // Remote access
    pub session: Option<SessionState>,
    pub session_error: Option<String>,
    pub remote_error: Option<String>,
    pub remote_notice: Option<String>,
    pub draft: RemoteDraft,
    pub(crate) baseline: RemoteDraft,
    draft_initialized: bool,
    pub bind_combo: ComboboxState,
    pub(crate) applying_remote: bool,
    pub editing_password: bool,
    pub removing_password: bool,
    pub current_password: TextEdit,
    pub new_password: TextEdit,
    pub repeat_password: TextEdit,
    pub password_error: Option<String>,
    pub(crate) password_pending: bool,
    pub sign_out_error: Option<String>,
    pub(crate) signing_out: bool,
}

impl Default for AccessState {
    fn default() -> Self {
        Self {
            next_seq: 0,
            pending: HashMap::new(),
            hosts_error: None,
            host_name: TextEdit::new(""),
            host_name_for: None,
            host_name_error: None,
            host_name_pending: false,
            pairing_open: false,
            pair_url: TextEdit::new(""),
            pair_code: TextEdit::new(""),
            pair_error: None,
            pairing_pending: false,
            code: None,
            code_pending: false,
            assistant_error: None,
            assistant_pending: false,
            session: None,
            session_error: None,
            remote_error: None,
            remote_notice: None,
            draft: RemoteDraft::default(),
            baseline: RemoteDraft::default(),
            draft_initialized: false,
            bind_combo: ComboboxState::default(),
            applying_remote: false,
            editing_password: false,
            removing_password: false,
            current_password: TextEdit::new(""),
            new_password: TextEdit::new(""),
            repeat_password: TextEdit::new(""),
            password_error: None,
            password_pending: false,
            sign_out_error: None,
            signing_out: false,
        }
    }
}

impl AccessState {
    /// Offline demo state aligned with the demo host overview and remote view.
    pub fn demo(hosts: Option<&HostOverview>, remote: Option<&RemoteAccessView>) -> Self {
        let mut state = Self::default();
        if let Some(host) = hosts {
            state.host_name = TextEdit::new(host.identity.name.as_str());
            state.host_name_for = Some(host.identity.name.clone());
        }
        if let Some(view) = remote {
            state.session = Some(SessionState {
                password_set: view.password_set,
                signed_in: true,
                tailnet: matches!(view.running.mode, RemoteAccessMode::Tailscale)
                    || matches!(
                        view.saved.as_ref().map(|saved| saved.mode),
                        Some(RemoteAccessMode::Tailscale)
                    ),
            });
            state.baseline = RemoteDraft::from_view(view);
            state.draft = state.baseline.clone();
            state.draft_initialized = true;
        }
        state
    }

    fn next_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        self.next_seq
    }

    pub(crate) fn has_page_state(&self) -> bool {
        !self.pending.is_empty()
            || self.host_name_pending
            || self.host_name_error.is_some()
            || self.pairing_open
            || self.pairing_pending
            || self.pair_error.is_some()
            || self.code.is_some()
            || self.code_pending
            || self.assistant_pending
            || self.assistant_error.is_some()
            || self.editing_password
            || self.password_pending
            || self.applying_remote
            || self.signing_out
            || self.hosts_error.is_some()
            || self.remote_error.is_some()
            || self.session_error.is_some()
            || self.draft != self.baseline
    }

    pub(crate) fn text_focused(&self) -> bool {
        self.host_name.focused
            || self.pair_url.focused
            || self.pair_code.focused
            || self.current_password.focused
            || self.new_password.focused
            || self.repeat_password.focused
            || self.bind_combo.is_open()
    }

    pub fn password_set(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.password_set)
    }

    pub fn password_ready(&self) -> bool {
        (!self.password_set() || !self.current_password.text.is_empty())
            && (self.removing_password || !self.new_password.text.is_empty())
    }

    pub fn remote_changed(&self, view: &RemoteAccessView) -> bool {
        draft_changed(view, &self.draft)
    }

    pub fn remote_applicable(&self, view: Option<&RemoteAccessView>) -> bool {
        match self.draft.mode {
            RemoteAccessMode::Local => true,
            RemoteAccessMode::Tailscale => view.is_some_and(|view| {
                matches!(
                    view.tailscale,
                    patterm_protocol::remote::TailscaleView::Connected { .. }
                )
            }),
            RemoteAccessMode::Network => {
                self.draft
                    .bind
                    .as_deref()
                    .is_some_and(|bind| !bind.is_empty())
                    && self.password_set()
            }
        }
    }

    pub fn nav_hint(&self, remote: Option<&RemoteAccessView>) -> Option<&'static str> {
        let mode = remote.and_then(|view| {
            view.saved
                .as_ref()
                .map(|saved| saved.mode)
                .or(Some(view.running.mode))
        })?;
        match mode {
            RemoteAccessMode::Tailscale => Some("Tailscale"),
            RemoteAccessMode::Network => Some("Network"),
            RemoteAccessMode::Local => None,
        }
    }

    fn clear_secrets(&mut self) {
        self.editing_password = false;
        self.removing_password = false;
        self.current_password = TextEdit::new("");
        self.new_password = TextEdit::new("");
        self.repeat_password = TextEdit::new("");
        self.password_error = None;
        self.password_pending = false;
        self.sign_out_error = None;
        self.signing_out = false;
    }

    fn reset_page(&mut self) {
        self.pending.clear();
        self.hosts_error = None;
        self.host_name = TextEdit::new("");
        self.host_name_for = None;
        self.host_name_error = None;
        self.host_name_pending = false;
        self.pairing_open = false;
        self.pair_url = TextEdit::new("");
        self.pair_code = TextEdit::new("");
        self.pair_error = None;
        self.pairing_pending = false;
        self.code = None;
        self.code_pending = false;
        self.assistant_error = None;
        self.assistant_pending = false;
        self.session = None;
        self.session_error = None;
        self.remote_error = None;
        self.remote_notice = None;
        self.draft = RemoteDraft::default();
        self.baseline = RemoteDraft::default();
        self.draft_initialized = false;
        self.bind_combo = ComboboxState::default();
        self.applying_remote = false;
        self.clear_secrets();
    }

    fn reset_remote_editors(&mut self) {
        self.remote_error = None;
        self.remote_notice = None;
        self.applying_remote = false;
        self.bind_combo = ComboboxState::default();
        self.clear_secrets();
        self.session = None;
        self.session_error = None;
    }

    fn reset_hosts_editors(&mut self) {
        self.pending
            .retain(|_, pending| !matches!(pending.op, AccessOp::LoadHosts));
        self.hosts_error = None;
        self.host_name = TextEdit::new("");
        self.host_name_for = None;
        self.host_name_error = None;
        self.host_name_pending = false;
        self.pairing_open = false;
        self.pair_url = TextEdit::new("");
        self.pair_code = TextEdit::new("");
        self.pair_error = None;
        self.pairing_pending = false;
        self.code = None;
        self.code_pending = false;
        self.assistant_error = None;
        self.assistant_pending = false;
    }

    pub(crate) fn apply_remote_view(&mut self, view: &RemoteAccessView, reset_draft: bool) {
        let baseline = RemoteDraft::from_view(view);
        let untouched = !self.draft_initialized || self.draft == self.baseline;
        self.baseline = baseline.clone();
        if reset_draft || untouched {
            self.draft = baseline;
        }
        self.draft_initialized = true;
    }

    fn reset_draft_from_view(&mut self, view: Option<&RemoteAccessView>) {
        if let Some(view) = view {
            self.baseline = RemoteDraft::from_view(view);
            self.draft = self.baseline.clone();
            self.draft_initialized = true;
        } else {
            self.baseline = RemoteDraft::default();
            self.draft = RemoteDraft::default();
            self.draft_initialized = false;
        }
        self.bind_combo = ComboboxState::default();
    }
}

// ── Request builders (existing server routes and protocol DTOs) ─────────────

pub(crate) fn load_hosts_command(id: String) -> NetCommand {
    NetCommand::HttpGet {
        id,
        path: "/api/hosts".into(),
    }
}

pub(crate) fn load_session_command(id: String) -> NetCommand {
    NetCommand::HttpGet {
        id,
        path: "/api/session".into(),
    }
}

pub(crate) fn load_remote_command(id: String) -> NetCommand {
    NetCommand::HttpGet {
        id,
        path: "/api/access/remote".into(),
    }
}

pub(crate) fn rename_command(id: String, name: &str) -> NetCommand {
    NetCommand::HttpPut {
        id,
        path: "/api/hosts/name".into(),
        body: serde_json::to_value(RenameHost {
            name: name.to_owned(),
        })
        .ok(),
    }
}

pub(crate) fn create_code_command(id: String) -> NetCommand {
    NetCommand::HttpPost {
        id,
        path: "/api/hosts/pairing-code".into(),
        body: None,
    }
}

pub(crate) fn cancel_code_command(id: String) -> NetCommand {
    NetCommand::HttpDelete {
        id,
        path: "/api/hosts/pairing-code".into(),
    }
}

pub(crate) fn pair_command(id: String, url: &str, code: &str) -> NetCommand {
    NetCommand::HttpPost {
        id,
        path: "/api/hosts/pair".into(),
        body: serde_json::to_value(PairHost {
            url: url.to_owned(),
            code: code.to_owned(),
        })
        .ok(),
    }
}

pub(crate) fn save_assistant_command(
    id: String,
    bots: &[Bot],
    user_name: &Option<String>,
    revision: &Option<String>,
) -> NetCommand {
    NetCommand::HttpPut {
        id,
        path: "/api/settings/bots".into(),
        body: Some(json!({
            "bots": bots,
            "userName": user_name,
            "revision": revision,
        })),
    }
}

pub(crate) fn update_remote_command(id: String, remote: &RemoteAccess) -> NetCommand {
    NetCommand::HttpPost {
        id,
        path: "/api/access/remote".into(),
        body: serde_json::to_value(remote).ok(),
    }
}

pub(crate) fn change_password_command(id: String, change: &PasswordChange) -> NetCommand {
    NetCommand::HttpPost {
        id,
        path: "/api/access/password".into(),
        body: serde_json::to_value(change).ok(),
    }
}

pub(crate) fn logout_command(id: String) -> NetCommand {
    NetCommand::HttpPost {
        id,
        path: "/api/logout".into(),
        body: Some(json!({})),
    }
}

// ── AppState integration ────────────────────────────────────────────────────

impl AppState {
    fn access_live(&self) -> bool {
        self.conn == ConnState::Live && self.net.is_some()
    }

    fn access_local_pin(&self) -> Option<HostPin> {
        let pin = self.settings.host.pin();
        (pin.host.is_none() && self.settings.host.selected().is_none()).then_some(pin)
    }

    fn access_fenced_id(&self, seq: u64) -> String {
        self.settings.host.fence(&format!("settings:access:{seq}"))
    }

    fn access_begin(&mut self, op: AccessOp) -> Option<u64> {
        let pin = self.access_local_pin()?;
        if !self.access_live() {
            return None;
        }
        let seq = self.settings.access.next_seq();
        self.settings
            .access
            .pending
            .insert(seq, PendingAccess { pin, op });
        Some(seq)
    }

    fn access_send(&self, cmd: NetCommand) {
        if self.conn != ConnState::Live {
            return;
        }
        if let Some(net) = &self.net {
            net.send(cmd);
        }
    }

    fn access_send_request(&mut self, op: AccessOp, build: impl FnOnce(String) -> NetCommand) {
        if let Some(seq) = self.access_begin(op) {
            let id = self.access_fenced_id(seq);
            self.access_send(build(id));
        }
    }

    fn access_drop_loads(&mut self, loads: &[&str]) {
        self.settings.access.pending.retain(|_, pending| {
            !loads.iter().any(|name| {
                matches!(
                    (&pending.op, *name),
                    (AccessOp::LoadHosts, "hosts")
                        | (AccessOp::LoadSession, "session")
                        | (AccessOp::LoadRemote { .. }, "remote")
                )
            })
        });
    }

    fn access_pending_op(&self, pred: impl Fn(&AccessOp) -> bool) -> bool {
        self.settings
            .access
            .pending
            .values()
            .any(|pending| pred(&pending.op))
    }

    pub(crate) fn access_on_disconnect(&mut self) {
        self.settings.access.reset_page();
        self.settings.remote = None;
    }

    pub(crate) fn access_on_connected(&mut self) {
        self.settings.access.reset_page();
        self.settings.access.session = None;
        self.settings.remote = None;
    }

    fn access_cancel_active_code(&mut self) {
        if self.settings.access.code.is_none() {
            return;
        }
        self.settings.access.code = None;
        if !self.access_live() || self.access_local_pin().is_none() {
            return;
        }
        let seq = self.settings.access.next_seq();
        let id = self.access_fenced_id(seq);
        self.access_send(cancel_code_command(id));
    }

    pub(crate) fn access_on_leave(&mut self) {
        self.access_cancel_active_code();
        let view = self.settings.remote.clone();
        self.settings.access.reset_page();
        self.settings.access.reset_draft_from_view(view.as_ref());
    }

    pub(crate) fn access_on_host_change(&mut self) {
        self.settings.access.reset_page();
        self.settings.remote = None;
    }

    pub(crate) fn access_on_section_leave(&mut self, section: super::SettingsSection) {
        if matches!(
            section,
            super::SettingsSection::Hosts | super::SettingsSection::RemoteAccess
        ) {
            self.access_on_leave();
        }
    }

    pub(crate) fn access_on_open_section(&mut self, section: super::SettingsSection) {
        match section {
            super::SettingsSection::Hosts => {
                self.settings.access.reset_hosts_editors();
                self.access_sync_host_name();
                if self.access_live() && self.settings.host.selected().is_none() {
                    self.access_load_hosts();
                }
            }
            super::SettingsSection::RemoteAccess => {
                self.settings.access.reset_remote_editors();
                let view = self.settings.remote.clone();
                self.settings.access.reset_draft_from_view(view.as_ref());
                if self.access_live() && self.settings.host.selected().is_none() {
                    self.access_load_session();
                    self.access_load_remote(true);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn access_load_all(&mut self) {
        if !self.access_live() || self.settings.host.selected().is_some() {
            return;
        }
        self.access_load_session();
        self.access_load_remote(false);
    }

    pub(crate) fn access_reload_remote(&mut self) {
        if !self.access_live() || self.settings.host.selected().is_some() {
            return;
        }
        self.access_load_remote(false);
    }

    fn access_load_hosts(&mut self) {
        if self.access_pending_op(|op| {
            matches!(
                op,
                AccessOp::LoadHosts | AccessOp::RenameHost | AccessOp::Pair
            )
        }) {
            return;
        }
        self.access_send_request(AccessOp::LoadHosts, load_hosts_command);
    }

    fn access_load_session(&mut self) {
        if self.access_pending_op(|op| {
            matches!(
                op,
                AccessOp::LoadSession | AccessOp::ChangePassword | AccessOp::Logout
            )
        }) {
            return;
        }
        self.access_send_request(AccessOp::LoadSession, load_session_command);
    }

    fn access_load_remote(&mut self, reset_draft: bool) {
        if self.access_pending_op(|op| {
            matches!(
                op,
                AccessOp::UpdateRemote | AccessOp::ChangePassword | AccessOp::Logout
            )
        }) {
            return;
        }
        if let Some(pending) = self
            .settings
            .access
            .pending
            .values_mut()
            .find(|pending| matches!(pending.op, AccessOp::LoadRemote { .. }))
        {
            if reset_draft && let AccessOp::LoadRemote { reset_draft: flag } = &mut pending.op {
                *flag = true;
            }
            return;
        }
        self.access_send_request(AccessOp::LoadRemote { reset_draft }, load_remote_command);
    }

    pub(crate) fn access_on_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(seq) = kind
            .strip_prefix("access:")
            .and_then(|rest| rest.parse::<u64>().ok())
        else {
            return;
        };
        let Some(pending) = self.settings.access.pending.remove(&seq) else {
            return;
        };
        if !self.settings.host.holds(&pending.pin) || pending.pin.host.is_some() {
            return;
        }
        let failure = || {
            error
                .clone()
                .unwrap_or_else(|| "The request failed.".to_owned())
        };
        match pending.op {
            AccessOp::LoadHosts => {
                if !ok {
                    self.settings.access.hosts_error = Some(failure());
                    return;
                }
                let Some(overview) =
                    result.and_then(|value| serde_json::from_value::<HostOverview>(value).ok())
                else {
                    self.settings.access.hosts_error = Some("Unexpected host response.".into());
                    return;
                };
                self.settings.access.hosts_error = None;
                self.access_apply_overview(overview);
            }
            AccessOp::LoadSession => {
                if !ok {
                    self.settings.access.session_error = Some(failure());
                    return;
                }
                let Some(session) =
                    result.and_then(|value| serde_json::from_value::<ServerSession>(value).ok())
                else {
                    self.settings.access.session_error =
                        Some("Unexpected session response.".into());
                    return;
                };
                self.settings.access.session_error = None;
                self.settings.access.session = Some(SessionState::from(session));
            }
            AccessOp::LoadRemote { reset_draft } => {
                if !ok {
                    self.settings.access.remote_error = Some(failure());
                    return;
                }
                let Some(view) =
                    result.and_then(|value| serde_json::from_value::<RemoteAccessView>(value).ok())
                else {
                    self.settings.access.remote_error =
                        Some("Unexpected remote access response.".into());
                    return;
                };
                self.settings.access.remote_error = None;
                self.settings.remote = Some(view.clone());
                self.settings.access.apply_remote_view(&view, reset_draft);
                if let Some(session) = self.settings.access.session.as_mut() {
                    session.password_set = view.password_set;
                }
            }
            AccessOp::RenameHost => {
                self.settings.access.host_name_pending = false;
                if !ok {
                    self.settings.access.host_name_error = Some(failure());
                    return;
                }
                let Some(overview) =
                    result.and_then(|value| serde_json::from_value::<HostOverview>(value).ok())
                else {
                    self.settings.access.host_name_error = Some("Unexpected host response.".into());
                    return;
                };
                self.settings.access.host_name_error = None;
                self.access_apply_overview(overview);
            }
            AccessOp::CreateCode => {
                self.settings.access.code_pending = false;
                if !ok {
                    self.settings.access.hosts_error = Some(failure());
                    return;
                }
                let Some(code) =
                    result.and_then(|value| serde_json::from_value::<PairingCode>(value).ok())
                else {
                    self.settings.access.hosts_error = Some("Unexpected pairing response.".into());
                    return;
                };
                let expires_ms = code
                    .expires_at
                    .parse::<jiff::Timestamp>()
                    .map_or_else(|_| now_ms() + 600_000, |stamp| stamp.as_millisecond());
                self.settings.access.hosts_error = None;
                self.settings.access.code = Some(PairingCodeState {
                    code: code.code,
                    expires_at: code.expires_at,
                    expires_ms,
                });
            }
            AccessOp::Pair => {
                self.settings.access.pairing_pending = false;
                if !ok {
                    self.settings.access.pair_error = Some(failure());
                    return;
                }
                let Some(overview) =
                    result.and_then(|value| serde_json::from_value::<HostOverview>(value).ok())
                else {
                    self.settings.access.pair_error = Some("Unexpected host response.".into());
                    return;
                };
                self.settings.access.pairing_open = false;
                self.settings.access.pair_url = TextEdit::new("");
                self.settings.access.pair_code = TextEdit::new("");
                self.settings.access.pair_error = None;
                self.access_apply_overview(overview);
            }
            AccessOp::SaveAssistant { bot_id, previous } => {
                self.settings.access.assistant_pending = false;
                if !ok {
                    if let Some(bot) = self.settings.bots.iter_mut().find(|bot| bot.id == bot_id) {
                        bot.enabled = previous;
                    }
                    self.settings.access.assistant_error = Some(failure());
                    return;
                }
                let Some(saved) =
                    result.and_then(|value| serde_json::from_value::<SavedBotsWire>(value).ok())
                else {
                    self.settings.access.assistant_error =
                        Some("Unexpected bot settings response.".into());
                    return;
                };
                self.settings.bots = saved.bots;
                self.settings.bot_user_name = saved.user_name;
                self.settings.bots_revision = saved.revision;
                self.settings.bots_loaded = true;
                self.settings.access.assistant_error = None;
            }
            AccessOp::UpdateRemote => {
                self.settings.access.applying_remote = false;
                if !ok {
                    self.settings.access.remote_error = Some(failure());
                    return;
                }
                let restarting = result
                    .as_ref()
                    .and_then(|value| value.get("restarting"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let Some(view) =
                    result.and_then(|value| serde_json::from_value::<RemoteAccessView>(value).ok())
                else {
                    self.settings.access.remote_error =
                        Some("Unexpected remote access response.".into());
                    return;
                };
                self.settings.access.remote_error = None;
                self.settings.remote = Some(view.clone());
                self.settings.access.apply_remote_view(&view, true);
                if let Some(session) = self.settings.access.session.as_mut() {
                    session.password_set = view.password_set;
                }
                self.settings.access.remote_notice = Some(if restarting {
                    "Restarting Patterm’s web server. This page reconnects in a few seconds.".into()
                } else {
                    "Saved. Restart Patterm to apply it.".into()
                });
            }
            AccessOp::ChangePassword => {
                self.settings.access.password_pending = false;
                if !ok {
                    self.settings.access.password_error = Some(failure());
                    return;
                }
                let Some(state) =
                    result.and_then(|value| serde_json::from_value::<PasswordState>(value).ok())
                else {
                    self.settings.access.password_error =
                        Some("Unexpected password response.".into());
                    return;
                };
                self.access_stop_password_edit();
                if let Some(session) = self.settings.access.session.as_mut() {
                    session.password_set = state.password_set;
                    if !state.password_set {
                        session.signed_in = true;
                    }
                }
                if let Some(remote) = self.settings.remote.as_mut() {
                    remote.password_set = state.password_set;
                }
                self.access_load_session();
            }
            AccessOp::Logout => {
                self.settings.access.signing_out = false;
                if !ok {
                    self.settings.access.sign_out_error = Some(failure());
                    return;
                }
                let was_password = self.settings.access.password_set()
                    || self
                        .settings
                        .remote
                        .as_ref()
                        .is_some_and(|view| view.password_set);
                self.settings.access.reset_page();
                self.settings.remote = None;
                self.settings.loaded = false;
                self.settings.host.refence();
                self.settings_drop_host_data();
                self.settings.confirm = None;
                self.host_edit_on_disconnect();
                self.password = TextEdit::new("");
                self.auth_error = None;
                self.media = self.media.emptied();
                self.previews.clear();
                #[cfg(target_arch = "wasm32")]
                self.clear_tab_previews();
                if was_password {
                    self.conn = ConnState::AuthRequired;
                    self.conn_detail = "Sign in to connect to Patterm".into();
                } else {
                    self.conn = ConnState::Connecting;
                    self.conn_detail = "Reconnecting...".into();
                }
                if let Some(net) = &self.net {
                    net.send(NetCommand::Reconnect);
                }
            }
        }
    }

    fn access_apply_overview(&mut self, overview: HostOverview) {
        let previous = self.settings.hosts.clone();
        self.settings_observe_peer(&overview.peers);
        self.settings.hosts = Some(overview.clone());
        self.host_edit_sync_overview();
        self.hosts_on_reply();
        self.access_observe_hosts(previous.as_ref(), &overview);
    }

    pub(crate) fn access_observe_hosts(
        &mut self,
        previous: Option<&HostOverview>,
        next: &HostOverview,
    ) {
        if let Some(old) = previous
            && old.identity.host_id != next.identity.host_id
        {
            self.settings.access.reset_page();
        }
        let current = next.identity.name.clone();
        let renamed = self
            .settings
            .access
            .host_name_for
            .as_deref()
            .is_some_and(|old| old != current);
        let first = self.settings.access.host_name_for.is_none();
        if renamed || first || self.settings.access.host_name.text.is_empty() {
            self.settings.access.host_name = TextEdit::new(current.as_str());
        }
        self.settings.access.host_name_for = Some(current);
        if let Some(old) = previous
            && self.settings.access.code.is_some()
            && next
                .peers
                .iter()
                .any(|peer| !old.peers.iter().any(|known| known.host_id == peer.host_id))
        {
            self.settings.access.code = None;
        }
    }

    pub(crate) fn access_sync_host_name(&mut self) {
        let Some(overview) = self.settings.hosts.clone() else {
            return;
        };
        self.access_observe_hosts(None, &overview);
    }

    pub(crate) fn access_poll(&mut self, tx: &mut rune::Tx) -> bool {
        let Some(expires_ms) = self
            .settings
            .access
            .code
            .as_ref()
            .map(|code| code.expires_ms)
        else {
            return false;
        };
        let now = now_ms();
        if expires_ms <= now {
            self.settings.access.code = None;
            return true;
        }
        // Keep the "minutes left" text fresh while a code is shown.
        let until_next_second = (1000 - now.rem_euclid(1000)).clamp(1, 1000);
        tx.wake_after(Duration::from_millis(until_next_second as u64));
        false
    }

    // ── Hosts controls ─────────────────────────────────────────────────────

    pub fn access_open_pairing(&mut self) {
        self.settings.access.pairing_open = true;
    }

    pub fn access_cancel_pairing(&mut self) {
        if self.settings.access.pairing_pending {
            return;
        }
        self.settings.access.pairing_open = false;
        self.settings.access.pair_url = TextEdit::new("");
        self.settings.access.pair_code = TextEdit::new("");
        self.settings.access.pair_error = None;
    }

    pub fn access_show_pairing_code(&mut self) {
        if self.settings.access.code.is_some() || self.settings.access.code_pending {
            return;
        }
        let Some(overview) = self.settings.hosts.as_ref() else {
            return;
        };
        if !overview.accepts_pairing {
            return;
        }
        if self.conn == ConnState::Demo {
            let expires_ms = now_ms() + 600_000;
            let expires_at = jiff::Timestamp::from_millisecond(expires_ms)
                .map(|stamp| stamp.to_string())
                .unwrap_or_default();
            self.settings.access.code = Some(PairingCodeState {
                code: "ABCD-EFGH".into(),
                expires_at,
                expires_ms,
            });
            self.settings.access.hosts_error = None;
            return;
        }
        if !self.access_live() || self.access_local_pin().is_none() {
            self.settings.access.hosts_error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let Some(seq) = self.access_begin(AccessOp::CreateCode) else {
            return;
        };
        let id = self.access_fenced_id(seq);
        self.settings.access.code_pending = true;
        self.settings.access.hosts_error = None;
        self.access_send(create_code_command(id));
    }

    pub fn access_hide_code(&mut self) {
        self.settings.access.code = None;
        if !self.access_live() || self.access_local_pin().is_none() {
            return;
        }
        let seq = self.settings.access.next_seq();
        let id = self.access_fenced_id(seq);
        self.access_send(cancel_code_command(id));
    }

    pub fn access_pair(&mut self) {
        if self.settings.access.pairing_pending {
            return;
        }
        let url = self.settings.access.pair_url.text.clone();
        let code = self.settings.access.pair_code.text.clone();
        if url.trim().is_empty() || code.trim().is_empty() {
            return;
        }
        if self.conn == ConnState::Demo {
            self.settings.access.pair_error = Some("Pairing needs a live connection.".into());
            return;
        }
        if !self.access_live() || self.access_local_pin().is_none() {
            self.settings.access.pair_error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let Some(seq) = self.access_begin(AccessOp::Pair) else {
            return;
        };
        self.access_drop_loads(&["hosts"]);
        let id = self.access_fenced_id(seq);
        self.settings.access.pairing_pending = true;
        self.settings.access.pair_error = None;
        self.access_send(pair_command(id, &url, &code));
    }

    pub fn access_save_name(&mut self) {
        if self.settings.access.host_name_pending {
            return;
        }
        let Some(overview) = self.settings.hosts.clone() else {
            return;
        };
        let text = self.settings.access.host_name.text.clone();
        if text.trim().to_lowercase() == overview.identity.name {
            return;
        }
        if self.conn == ConnState::Demo {
            let name = text.trim().to_lowercase();
            if !valid_demo_host_name(&name) {
                self.settings.access.host_name_error = Some(HOST_NAME_RULE.into());
                return;
            }
            if overview.peers.iter().any(|peer| peer.name == name) {
                self.settings.access.host_name_error =
                    Some(format!("A paired host is already called {name}."));
                return;
            }
            if let Some(hosts) = self.settings.hosts.as_mut() {
                hosts.identity.name = name;
            }
            self.settings.access.host_name_error = None;
            let updated = self.settings.hosts.clone();
            if let Some(updated) = updated {
                self.access_observe_hosts(Some(&overview), &updated);
            }
            return;
        }
        if !self.access_live() || self.access_local_pin().is_none() {
            self.settings.access.host_name_error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let Some(seq) = self.access_begin(AccessOp::RenameHost) else {
            return;
        };
        self.access_drop_loads(&["hosts"]);
        let id = self.access_fenced_id(seq);
        self.settings.access.host_name_pending = true;
        self.settings.access.host_name_error = None;
        self.access_send(rename_command(id, &text));
    }

    pub fn access_toggle_local_assistant(&mut self) {
        if self.settings.access.assistant_pending {
            return;
        }
        let Some(bot) = self
            .settings
            .bots
            .iter()
            .find(|bot| bot.id == ASSISTANT_BOT_ID)
        else {
            return;
        };
        let previous = bot.enabled;
        let next = !previous;
        if self.conn == ConnState::Demo {
            if let Some(bot) = self
                .settings
                .bots
                .iter_mut()
                .find(|bot| bot.id == ASSISTANT_BOT_ID)
            {
                bot.enabled = next;
            }
            self.settings.access.assistant_error = None;
            return;
        }
        if !self.access_live() || self.access_local_pin().is_none() {
            self.settings.access.assistant_error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let mut bots = self.settings.bots.clone();
        let Some(bot) = bots.iter_mut().find(|bot| bot.id == ASSISTANT_BOT_ID) else {
            return;
        };
        bot.enabled = next;
        let user_name = self.settings.bot_user_name.clone();
        let revision = self.settings.bots_revision.clone();
        let Some(seq) = self.access_begin(AccessOp::SaveAssistant {
            bot_id: ASSISTANT_BOT_ID.into(),
            previous,
        }) else {
            return;
        };
        let id = self.access_fenced_id(seq);
        self.settings.access.assistant_pending = true;
        self.settings.access.assistant_error = None;
        if let Some(bot) = self
            .settings
            .bots
            .iter_mut()
            .find(|bot| bot.id == ASSISTANT_BOT_ID)
        {
            bot.enabled = next;
        }
        self.access_send(save_assistant_command(id, &bots, &user_name, &revision));
    }

    // ── Remote access controls ─────────────────────────────────────────────

    pub fn access_set_remote_mode(&mut self, mode: RemoteAccessMode) {
        if self.settings.remote.is_none() {
            return;
        }
        if self.settings.access.draft.mode == mode {
            return;
        }
        self.settings.access.draft.mode = mode;
        self.settings.access.bind_combo = ComboboxState::default();
    }

    pub fn access_toggle_remote_owner(&mut self) {
        let Some(view) = self.settings.remote.as_ref() else {
            return;
        };
        if self.settings.access.draft.mode != RemoteAccessMode::Tailscale {
            return;
        }
        let patterm_protocol::remote::TailscaleView::Connected { owner_login, .. } =
            &view.tailscale
        else {
            return;
        };
        let Some(owner) = owner_login.clone() else {
            return;
        };
        let draft = &mut self.settings.access.draft;
        draft.owner_login = if draft.owner_login.is_some() {
            None
        } else {
            Some(owner)
        };
    }

    pub fn access_pick_remote_bind(&mut self, bind: &str) {
        let Some(view) = self.settings.remote.as_ref() else {
            return;
        };
        if !view.addresses.iter().any(|address| address == bind) {
            return;
        }
        self.settings.access.draft.bind = Some(bind.to_owned());
        self.settings.access.bind_combo.close();
    }

    pub fn access_reset_remote_draft(&mut self) {
        let baseline = self.settings.access.baseline.clone();
        self.settings.access.draft = baseline;
        self.settings.access.bind_combo = ComboboxState::default();
    }

    pub fn access_apply_remote(&mut self) {
        if self.settings.access.applying_remote {
            return;
        }
        let Some(view) = self.settings.remote.clone() else {
            return;
        };
        if !self.settings.access.remote_changed(&view)
            || !self.settings.access.remote_applicable(Some(&view))
        {
            return;
        }
        let draft = self.settings.access.draft.clone();
        let input = RemoteAccess {
            mode: draft.mode,
            bind: (draft.mode == RemoteAccessMode::Network)
                .then(|| draft.bind.clone())
                .flatten(),
            owner_login: (draft.mode == RemoteAccessMode::Tailscale)
                .then(|| draft.owner_login.clone())
                .flatten(),
        };
        if self.conn == ConnState::Demo {
            let mut next = view;
            next.saved = Some(input);
            let restarting = next.can_restart;
            self.settings.remote = Some(next.clone());
            self.settings.access.apply_remote_view(&next, true);
            self.settings.access.remote_error = None;
            self.settings.access.remote_notice = Some(if restarting {
                "Restarting Patterm’s web server. This page reconnects in a few seconds.".into()
            } else {
                "Saved. Restart Patterm to apply it.".into()
            });
            return;
        }
        if !self.access_live() || self.access_local_pin().is_none() {
            self.settings.access.remote_error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let Some(seq) = self.access_begin(AccessOp::UpdateRemote) else {
            return;
        };
        self.access_drop_loads(&["remote"]);
        let id = self.access_fenced_id(seq);
        self.settings.access.applying_remote = true;
        self.settings.access.remote_error = None;
        self.access_send(update_remote_command(id, &input));
    }

    pub fn access_start_password_edit(&mut self) {
        if self.settings.access.session.is_none() {
            return;
        }
        self.settings.access.editing_password = true;
        self.settings.access.removing_password = false;
        self.settings.access.password_error = None;
    }

    pub fn access_start_password_remove(&mut self) {
        if !self.settings.access.password_set() {
            return;
        }
        self.settings.access.editing_password = true;
        self.settings.access.removing_password = true;
        self.settings.access.password_error = None;
    }

    pub fn access_stop_password_edit(&mut self) {
        if self.settings.access.password_pending {
            return;
        }
        self.settings.access.clear_secrets();
    }

    pub fn access_save_password(&mut self) {
        if self.settings.access.password_pending || !self.settings.access.editing_password {
            return;
        }
        if !self.settings.access.removing_password
            && self.settings.access.new_password.text != self.settings.access.repeat_password.text
        {
            self.settings.access.password_error = Some("The new passwords are different".into());
            return;
        }
        if !self.settings.access.password_ready() {
            return;
        }
        let password_set = self.settings.access.password_set();
        let removing = self.settings.access.removing_password;
        let current = password_set.then(|| self.settings.access.current_password.text.clone());
        let password = (!removing).then(|| self.settings.access.new_password.text.clone());
        if self.conn == ConnState::Demo {
            if let Some(next) = password.as_deref() {
                let len = next.encode_utf16().count();
                if len < 8 {
                    self.settings.access.password_error = Some("Use at least 8 characters".into());
                    return;
                }
                if len > 1024 {
                    self.settings.access.password_error =
                        Some("Use at most 1024 characters".into());
                    return;
                }
            }
            let next_set = !removing;
            self.settings.access.clear_secrets();
            if let Some(session) = self.settings.access.session.as_mut() {
                session.password_set = next_set;
                if !next_set {
                    session.signed_in = true;
                }
            }
            if let Some(remote) = self.settings.remote.as_mut() {
                remote.password_set = next_set;
            }
            return;
        }
        if !self.access_live() || self.access_local_pin().is_none() {
            self.settings.access.password_error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let Some(seq) = self.access_begin(AccessOp::ChangePassword) else {
            return;
        };
        self.access_drop_loads(&["session", "remote"]);
        let id = self.access_fenced_id(seq);
        self.settings.access.password_pending = true;
        self.settings.access.password_error = None;
        let change = PasswordChange { current, password };
        self.access_send(change_password_command(id, &change));
    }

    pub fn access_sign_out(&mut self) {
        if self.settings.access.signing_out {
            return;
        }
        if self.conn == ConnState::Demo {
            if let Some(session) = self.settings.access.session.as_mut() {
                session.signed_in = false;
            }
            self.settings.access.clear_secrets();
            return;
        }
        if !self.access_live() || self.access_local_pin().is_none() {
            self.settings.access.sign_out_error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let Some(seq) = self.access_begin(AccessOp::Logout) else {
            return;
        };
        self.access_drop_loads(&["hosts", "session", "remote"]);
        let id = self.access_fenced_id(seq);
        self.settings.access.signing_out = true;
        self.settings.access.sign_out_error = None;
        self.access_send(logout_command(id));
    }
}

fn valid_demo_host_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let edge = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    (1..=32).contains(&bytes.len())
        && bytes.first().is_some_and(edge)
        && bytes.last().is_some_and(edge)
        && bytes.iter().all(|byte| edge(byte) || *byte == b'-')
}
