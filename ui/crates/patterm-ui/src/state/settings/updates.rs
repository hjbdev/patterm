//! Settings › About updates: the update settings/status of the host Settings shows, the
//! confirmation for installing a release, and the live requests behind them. Host-scoped
//! replies are fenced to both the page's host choice and this state's local epoch, so a late
//! reply from an earlier host, connection or visit never lands.

use patterm_protocol::updates::{
    LatestRelease, UpdateApplied, UpdateApply, UpdateChannel, UpdateSettings, UpdateSettingsChange,
    UpdateState, UpdateStatus,
};
use rune::Tx;
use serde_json::Value;

use super::super::hosts::{HostPin, HostScope};
use super::super::{AppState, ConnState, Tab};
use super::SettingsSection;
use crate::net::NetCommand;
use crate::state::routines::{format_iso, now_secs, parse_iso};

const POLL_SECONDS: f64 = 2.0;

/// The confirmation modal's pinned package and host.
#[derive(Clone, Debug)]
pub struct UpdateConfirm {
    /// The release version the owner opened the dialog for.
    pub version: String,
    /// The exact package digest confirmed with that version.
    pub sha256: String,
    /// The host the dialog was opened for; applying writes there or nowhere.
    pub pin: HostPin,
    pub applying: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct UpdatesUiState {
    pub state: Option<UpdateState>,
    pub loaded: bool,
    pub loading: bool,
    /// A manual Check now request is in flight (Vue's `checking`).
    pub checking: bool,
    pub error: Option<String>,
    pub confirm: Option<UpdateConfirm>,
    /// When the paired host's next poll is due (runtime seconds from `AppState::poll`).
    pub(crate) poll_at: Option<f64>,
    /// Bumped when the view is left, the host changes, or the connection/auth resets.
    pub(crate) epoch: u64,
    /// Newest read; replies to an older read are dropped.
    pub(crate) read_seq: u64,
}

impl UpdatesUiState {
    pub fn live() -> Self {
        Self::default()
    }

    /// Offline demo fixture: an available stable release on the build's own version.
    pub fn demo() -> Self {
        let version = super::patterm_version().to_owned();
        Self {
            state: Some(UpdateState {
                supported: true,
                current_version: Some(version),
                settings: UpdateSettings::default(),
                status: UpdateStatus::Available,
                checked_at: Some(format_iso(now_secs())),
                error: None,
                latest: Some(LatestRelease {
                    version: "0.9.0".into(),
                    prerelease: false,
                    published_at: "2026-12-09T12:00:00Z".into(),
                    notes_url: "https://github.com/hjbdev/patterm/releases/tag/v0.9.0".into(),
                    sha256: Some("a".repeat(64)),
                }),
                can_apply: true,
                apply_unavailable: None,
                requires_quit: false,
                restart_detail: "The server restarts to install the update. Agents and commands keep running, and browsers reconnect.".into(),
            }),
            loaded: true,
            loading: false,
            checking: false,
            error: None,
            confirm: None,
            poll_at: None,
            epoch: 0,
            read_seq: 0,
        }
    }

    /// Forget this host's update state and invalidate replies still owed for it.
    pub fn reset(&mut self) {
        let epoch = self.epoch.wrapping_add(1);
        *self = Self::default();
        self.epoch = epoch;
    }
}

/// Whether Restart to update may run in this window. A paired desktop install that needs
/// the app to quit must be updated on that host instead.
#[must_use]
pub fn can_apply_here(state: &UpdateState, remote: Option<&str>) -> bool {
    state.can_apply && (remote.is_none() || !state.requires_quit)
}

/// `relativeTime` in `resources/js/lib/format.ts`.
#[must_use]
pub fn relative_time(value: &str, now: i64) -> String {
    let Some(at) = parse_iso(value) else {
        return String::new();
    };
    let seconds = (now - at).max(0);
    if seconds < 60 {
        return "just now".into();
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes} {}", if minutes == 1 { "minute" } else { "minutes" });
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours} {}", if hours == 1 { "hour" } else { "hours" });
    }
    let days = hours / 24;
    if days < 30 {
        return format!("{days} {}", if days == 1 { "day" } else { "days" });
    }
    let months = days / 30;
    if months < 12 {
        return format!("{months} {}", if months == 1 { "month" } else { "months" });
    }
    let years = months / 12;
    format!("{years} {}", if years == 1 { "year" } else { "years" })
}

/// `updateStatus` in `AboutSettings.vue`.
#[must_use]
pub fn update_status_line(state: Option<&UpdateState>, remote: Option<&str>, now: i64) -> String {
    let Some(state) = state else {
        return String::new();
    };
    if !state.supported {
        return state.apply_unavailable.clone().unwrap_or_default();
    }
    let checked = state
        .checked_at
        .as_deref()
        .map(|at| format!(" Checked {}.", relative_time(at, now)))
        .unwrap_or_default();
    let version = state.latest.as_ref().map(|release| release.version.as_str()).unwrap_or("");
    match state.status {
        UpdateStatus::Checking => "Checking for updates…".into(),
        UpdateStatus::Installing => format!("Installing Patterm {version}…"),
        UpdateStatus::Error => {
            state.error.clone().unwrap_or_else(|| "The last check failed.".into())
        }
        UpdateStatus::UpToDate => format!("Patterm is up to date.{checked}"),
        UpdateStatus::Available => {
            if can_apply_here(state, remote) {
                format!("Patterm {version} is available.")
            } else {
                let note = if state.can_apply && remote.is_some() && state.requires_quit {
                    format!("Update Patterm directly on {}.", remote.unwrap_or_default())
                } else {
                    state.apply_unavailable.clone().unwrap_or_default()
                };
                if note.is_empty() {
                    format!("Patterm {version} is available.")
                } else {
                    format!("Patterm {version} is available. {note}")
                }
            }
        }
        UpdateStatus::Idle => {
            if state.settings.auto_check {
                "Patterm checks for updates shortly after it starts.".into()
            } else {
                "Automatic checks are off.".into()
            }
        }
    }
}

/// The version About shows for the host it is on.
#[must_use]
pub fn version_text(state: Option<&UpdateState>, remote: bool) -> String {
    match state.and_then(|state| state.current_version.as_deref()) {
        Some(version) => version.to_owned(),
        None if remote => {
            if state.is_some() {
                "Source checkout".into()
            } else {
                String::new()
            }
        }
        None => super::patterm_version().to_owned(),
    }
}

/// The confirmation's description: what the server says happens to it, and, for an update to
/// this window's own server, what happens to the window.
#[must_use]
pub fn confirmation_detail(confirm: &UpdateConfirm, state: Option<&UpdateState>) -> String {
    let detail = state.map(|state| state.restart_detail.as_str()).unwrap_or_default();
    if confirm.pin.host.is_some() || !crate::state::ui_build::can_restart() {
        return detail.to_owned();
    }
    let window =
        "Then this window restarts on the new version, or asks first if it holds an unsent draft.";
    if detail.is_empty() {
        window.to_owned()
    } else {
        format!("{detail} {window}")
    }
}

#[must_use]
pub fn confirmation_stale(confirm: &UpdateConfirm, state: Option<&UpdateState>) -> bool {
    let Some(latest) = state.and_then(|state| state.latest.as_ref()) else {
        return false;
    };
    latest.version != confirm.version || latest.sha256.clone().unwrap_or_default() != confirm.sha256
}

#[must_use]
pub fn confirmation_message(confirm: &UpdateConfirm, state: Option<&UpdateState>) -> String {
    let Some(latest) = state.and_then(|state| state.latest.as_ref()) else {
        return "The available release changed while this dialog was open.".into();
    };
    if latest.version != confirm.version {
        format!("Patterm {} is now the latest release.", latest.version)
    } else {
        format!("A new package for Patterm {} is available.", confirm.version)
    }
}

pub(super) fn updates_read_command(scope: &HostScope, epoch: u64, seq: u64) -> NetCommand {
    NetCommand::HttpGet {
        id: scope.fence(&format!("settings:updates:{epoch}:read:{seq}")),
        path: scope.path("/api/settings/updates"),
    }
}

pub(super) fn updates_settings_command(
    scope: &HostScope,
    epoch: u64,
    path: String,
    change: &UpdateSettingsChange,
) -> NetCommand {
    NetCommand::HttpPut {
        id: scope.fence(&format!("settings:updates:{epoch}:settings")),
        path,
        body: serde_json::to_value(change).ok(),
    }
}

pub(super) fn updates_check_command(scope: &HostScope, epoch: u64, path: String) -> NetCommand {
    NetCommand::HttpPost {
        id: scope.fence(&format!("settings:updates:{epoch}:check")),
        path,
        body: None,
    }
}

pub(super) fn updates_apply_command(
    scope: &HostScope,
    epoch: u64,
    path: String,
    apply: &UpdateApply,
) -> NetCommand {
    NetCommand::HttpPost {
        id: scope.fence(&format!("settings:updates:{epoch}:apply")),
        path,
        body: serde_json::to_value(apply).ok(),
    }
}

impl AppState {
    /// Send a read of the chosen host's update state. An in-flight read is left to finish.
    fn start_updates_read(&mut self, clear_error: bool) {
        if !self.settings_live() {
            return;
        }
        let updates = &mut self.settings.updates;
        if clear_error {
            updates.error = None;
        }
        updates.loading = true;
        updates.read_seq = updates.read_seq.wrapping_add(1);
        let (epoch, seq) = (updates.epoch, updates.read_seq);
        let cmd = updates_read_command(&self.settings.host, epoch, seq);
        self.settings_send(cmd);
    }

    /// Drop reads still owed by the selected host; action replies are authoritative.
    fn invalidate_update_reads(&mut self) {
        let updates = &mut self.settings.updates;
        updates.read_seq = updates.read_seq.wrapping_add(1);
        if updates.loading {
            updates.loading = false;
        }
    }

    /// Read the update state of the host Settings shows.
    pub fn settings_refresh_updates(&mut self) {
        if !self.settings_live() || self.settings.updates.loading {
            return;
        }
        self.start_updates_read(true);
    }

    /// Edit the update preferences for the host Settings shows, saving them there.
    fn save_update_settings(&mut self, next: UpdateSettings) {
        if self.conn == ConnState::Demo {
            if let Some(state) = self.settings.updates.state.as_mut() {
                let channel_changed = state.settings.channel != next.channel;
                state.settings = next;
                if channel_changed && state.status != UpdateStatus::Installing {
                    state.status = UpdateStatus::Idle;
                    state.checked_at = None;
                    state.latest = None;
                    state.can_apply = false;
                    state.error = None;
                }
            }
            self.settings.updates.error = None;
            return;
        }
        if !self.settings_live() || self.settings.updates.state.is_none() {
            return;
        }
        let pin = self.settings.host.pin();
        let path = match self.settings_host_write_path(&pin, "/api/settings/updates") {
            Ok(path) => path,
            Err(error) => {
                self.settings.updates.error = Some(error);
                return;
            }
        };
        if let Some(state) = self.settings.updates.state.as_mut() {
            state.settings = next.clone();
        }
        self.settings.updates.error = None;
        self.invalidate_update_reads();
        let change = UpdateSettingsChange {
            auto_check: Some(next.auto_check),
            channel: Some(next.channel),
        };
        let cmd = updates_settings_command(
            &self.settings.host,
            self.settings.updates.epoch,
            path,
            &change,
        );
        self.settings_send(cmd);
    }

    pub fn settings_update_toggle_auto_check(&mut self) {
        let Some(settings) =
            self.settings.updates.state.as_ref().map(|state| state.settings.clone())
        else {
            return;
        };
        self.save_update_settings(UpdateSettings {
            auto_check: !settings.auto_check,
            channel: settings.channel,
        });
    }

    pub fn settings_update_set_prerelease(&mut self, on: bool) {
        let Some(settings) =
            self.settings.updates.state.as_ref().map(|state| state.settings.clone())
        else {
            return;
        };
        let channel = if on {
            UpdateChannel::Prerelease
        } else {
            UpdateChannel::Stable
        };
        if settings.channel == channel {
            return;
        }
        self.save_update_settings(UpdateSettings {
            auto_check: settings.auto_check,
            channel,
        });
    }

    /// Settings › About Check now: asks the chosen host to check for a release.
    pub fn settings_update_check(&mut self) {
        if self.conn == ConnState::Demo {
            if let Some(state) = self.settings.updates.state.as_mut() {
                state.status = UpdateStatus::UpToDate;
                state.checked_at = Some(format_iso(now_secs()));
                state.error = None;
                state.latest = None;
                state.can_apply = false;
            }
            self.settings.updates.checking = false;
            self.settings.updates.error = None;
            return;
        }
        let installing = self
            .settings
            .updates
            .state
            .as_ref()
            .is_some_and(|state| state.status == UpdateStatus::Installing);
        if self.settings.updates.checking || installing {
            return;
        }
        if !self.settings_live() {
            return;
        }
        let pin = self.settings.host.pin();
        let path = match self.settings_host_write_path(&pin, "/api/updates/check") {
            Ok(path) => path,
            Err(error) => {
                self.settings.updates.error = Some(error);
                return;
            }
        };
        self.settings.updates.error = None;
        self.settings.updates.checking = true;
        self.invalidate_update_reads();
        let cmd = updates_check_command(&self.settings.host, self.settings.updates.epoch, path);
        self.settings_send(cmd);
    }

    /// Open the confirmation for the release the host currently offers.
    pub fn settings_update_open_confirm(&mut self) {
        let Some(state) = self.settings.updates.state.as_ref() else {
            return;
        };
        if !can_apply_here(state, self.settings.host.selected()) {
            return;
        }
        let Some(latest) = state.latest.as_ref() else {
            return;
        };
        self.settings.updates.confirm = Some(UpdateConfirm {
            version: latest.version.clone(),
            sha256: latest.sha256.clone().unwrap_or_default(),
            pin: self.settings.host.pin(),
            applying: false,
            error: None,
        });
    }

    /// Cancel the confirmation unless an install request is already being applied.
    pub fn settings_update_cancel_confirm(&mut self) {
        if self.settings.updates.confirm.as_ref().is_some_and(|confirm| confirm.applying) {
            return;
        }
        self.settings.updates.confirm = None;
    }

    /// Accept a newer release or reissued package in the open confirmation.
    pub fn settings_update_refresh_confirm(&mut self) {
        let Some(latest) =
            self.settings.updates.state.as_ref().and_then(|state| state.latest.as_ref())
        else {
            return;
        };
        if let Some(confirm) = self.settings.updates.confirm.as_mut() {
            confirm.version = latest.version.clone();
            confirm.sha256 = latest.sha256.clone().unwrap_or_default();
            confirm.error = None;
        }
    }

    /// Install the exact release and package digest the owner confirmed, on the pinned host.
    pub fn settings_update_apply(&mut self) {
        let Some(confirm) = self.settings.updates.confirm.clone() else {
            return;
        };
        if confirm.applying || confirmation_stale(&confirm, self.settings.updates.state.as_ref()) {
            return;
        }
        if self.conn == ConnState::Demo {
            if let Some(state) = self.settings.updates.state.as_mut() {
                state.status = UpdateStatus::Installing;
                state.can_apply = false;
                state.error = None;
            }
            self.settings.updates.confirm = None;
            return;
        }
        if !self.settings_live() {
            return;
        }
        let path = match self.settings_host_write_path(&confirm.pin, "/api/updates/apply") {
            Ok(path) => path,
            Err(error) => {
                if let Some(confirm) = self.settings.updates.confirm.as_mut() {
                    confirm.error = Some(error);
                }
                return;
            }
        };
        if let Some(current) = self.settings.updates.confirm.as_mut() {
            current.applying = true;
            current.error = None;
        }
        self.invalidate_update_reads();
        let apply = UpdateApply {
            confirmed: true,
            version: confirm.version,
            sha256: confirm.sha256,
        };
        let cmd =
            updates_apply_command(&self.settings.host, self.settings.updates.epoch, path, &apply);
        self.settings_send(cmd);
    }

    /// Poll the paired host's update state while it reports checking or installing, as Vue's
    /// remote `useUpdates` does. Local hosts get topic refreshes over the socket instead.
    pub(crate) fn settings_updates_poll(&mut self, now: f64, tx: &mut Tx) {
        let visible = self.tab == Tab::Settings
            && (self.settings.section == SettingsSection::About
                || (self.settings.searching()
                    && SettingsSection::About.matches(&self.settings.search.text)));
        let active = self.conn == ConnState::Live
            && self.settings.host.selected().is_some()
            && visible
            && self.settings.updates.state.as_ref().is_some_and(|state| {
                matches!(state.status, UpdateStatus::Checking | UpdateStatus::Installing)
            });
        if !active {
            self.settings.updates.poll_at = None;
            return;
        }
        let at = *self.settings.updates.poll_at.get_or_insert(now + POLL_SECONDS);
        if now >= at {
            self.settings.updates.poll_at = Some(now + POLL_SECONDS);
            if !self.settings.updates.loading {
                self.start_updates_read(false);
            }
        }
        tx.wake_after(std::time::Duration::from_secs_f64((at.max(now) - now).max(0.05)));
    }

    /// Handle an admitted `updates:` reply from `settings_on_net_reply`.
    pub(super) fn settings_updates_on_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(rest) = kind.strip_prefix("updates:") else {
            return;
        };
        let mut parts = rest.split(':');
        let Some(epoch) = parts.next().and_then(|part| part.parse::<u64>().ok()) else {
            return;
        };
        if epoch != self.settings.updates.epoch {
            return;
        }
        let op = parts.next().unwrap_or_default();
        match op {
            "read" => {
                let Some(seq) = parts.next().and_then(|part| part.parse::<u64>().ok()) else {
                    return;
                };
                if seq != self.settings.updates.read_seq {
                    return;
                }
                self.settings.updates.loading = false;
                if !ok {
                    if self.settings.updates.state.is_none() {
                        self.settings.updates.error =
                            Some(error.unwrap_or_else(|| "Could not read update status.".into()));
                    }
                    return;
                }
                if let Some(state) =
                    result.and_then(|value| serde_json::from_value::<UpdateState>(value).ok())
                {
                    self.settings.updates.state = Some(state);
                    self.settings.updates.loaded = true;
                }
            }
            "settings" => {
                self.invalidate_update_reads();
                if !ok {
                    self.settings.updates.error =
                        Some(error.unwrap_or_else(|| "Could not save update settings.".into()));
                    self.start_updates_read(false);
                    return;
                }
                if let Some(state) =
                    result.and_then(|value| serde_json::from_value::<UpdateState>(value).ok())
                {
                    self.settings.updates.state = Some(state);
                    self.settings.updates.loaded = true;
                    self.settings.updates.error = None;
                }
            }
            "check" => {
                self.invalidate_update_reads();
                self.settings.updates.checking = false;
                if !ok {
                    self.settings.updates.error =
                        Some(error.unwrap_or_else(|| "Could not check for updates.".into()));
                    return;
                }
                if let Some(state) =
                    result.and_then(|value| serde_json::from_value::<UpdateState>(value).ok())
                {
                    self.settings.updates.state = Some(state);
                    self.settings.updates.loaded = true;
                    self.settings.updates.error = None;
                }
            }
            "apply" => {
                self.invalidate_update_reads();
                if !ok {
                    let message = error.unwrap_or_else(|| "Could not install the update.".into());
                    if let Some(confirm) = self.settings.updates.confirm.as_mut() {
                        confirm.applying = false;
                        confirm.error = Some(message);
                    } else {
                        self.settings.updates.error = Some(message);
                    }
                    self.start_updates_read(false);
                    return;
                }
                if let Some(applied) =
                    result.and_then(|value| serde_json::from_value::<UpdateApplied>(value).ok())
                {
                    self.settings.updates.state = Some(applied.state);
                    self.settings.updates.loaded = true;
                    self.settings.updates.error = None;
                }
                let confirm = self.settings.updates.confirm.take();
                if confirm.is_some_and(|confirm| confirm.pin.host.is_none()) {
                    self.ui_build_update_applied();
                }
            }
            _ => {}
        }
    }
}
