//! Settings › Usage telemetry: the chosen host's opt-in settings and feedback. The project
//! key is never sent anywhere except the settings save for its own pinned host, never copied
//! into feedback/errors, and is dropped when Settings closes, the host changes, or the
//! connection/auth resets. Saves run one at a time without replaying after a reset.

use patterm_protocol::telemetry::{
    Sentiment, TelemetryAccepted, TelemetryFeedback, TelemetryHost, TelemetrySettings,
    TelemetrySettingsUpdate,
};
use rune::TextEdit;
use serde_json::Value;

use super::super::hosts::HostScope;
use super::super::{AppState, ConnState};
use crate::net::NetCommand;
use crate::state::uuid;

#[derive(Clone)]
pub struct TelemetryUiState {
    /// What the host last reported (the server's canonical settings).
    pub saved: TelemetrySettings,
    /// The draft fields the form edits.
    pub enabled: bool,
    pub host: TelemetryHost,
    pub api_key: TextEdit,
    pub note: TextEdit,
    pub loaded: bool,
    pub loading: bool,
    pub saving: bool,
    /// A change arrived while a save was in flight; save it when the reply lands.
    pub queued: bool,
    /// Bumped by every draft edit, so an older reply never overwrites newer typing.
    pub revision: u64,
    in_flight_revision: u64,
    pub error: Option<String>,
    pub sending_feedback: bool,
    pub feedback_status: Option<String>,
    pub(crate) epoch: u64,
}

impl Default for TelemetryUiState {
    fn default() -> Self {
        Self {
            saved: TelemetrySettings {
                enabled: false,
                api_key: String::new(),
                host: TelemetryHost::Us,
                epoch: None,
            },
            enabled: false,
            host: TelemetryHost::Us,
            api_key: TextEdit::new(""),
            note: TextEdit::new(""),
            loaded: false,
            loading: false,
            saving: false,
            queued: false,
            revision: 0,
            in_flight_revision: 0,
            error: None,
            sending_feedback: false,
            feedback_status: None,
            epoch: 0,
        }
    }
}

impl TelemetryUiState {
    pub fn live() -> Self {
        Self::default()
    }

    /// Offline demo fixture, opted in with a synthetic key so both sections show.
    pub fn demo() -> Self {
        let saved = TelemetrySettings {
            enabled: true,
            api_key: "phc_demo_patterm".into(),
            host: TelemetryHost::Us,
            epoch: Some("00000000-0000-4000-8000-000000000001".into()),
        };
        Self {
            saved: saved.clone(),
            enabled: saved.enabled,
            host: saved.host,
            api_key: TextEdit::new(&saved.api_key),
            note: TextEdit::new(""),
            loaded: true,
            loading: false,
            saving: false,
            queued: false,
            revision: 0,
            in_flight_revision: 0,
            error: None,
            sending_feedback: false,
            feedback_status: None,
            epoch: 0,
        }
    }

    /// Forget this host's settings, draft, pending save and feedback, invalidating replies.
    pub fn reset(&mut self) {
        let epoch = self.epoch.wrapping_add(1);
        *self = Self::default();
        self.epoch = epoch;
    }

    /// The trimmed project key the form would save.
    #[must_use]
    pub fn trimmed_key(&self) -> String {
        self.api_key.text.trim().to_owned()
    }

    /// Turning telemetry on needs a project key.
    #[must_use]
    pub fn can_enable(&self) -> bool {
        !self.trimmed_key().is_empty()
    }

    fn draft_update(&self) -> TelemetrySettingsUpdate {
        TelemetrySettingsUpdate {
            enabled: self.enabled,
            api_key: self.trimmed_key(),
            host: self.host,
        }
    }

    fn adopt_draft(&mut self) {
        self.enabled = self.saved.enabled;
        self.host = self.saved.host;
        self.api_key = TextEdit::new(&self.saved.api_key);
    }
}

pub(super) fn telemetry_read_command(scope: &HostScope, epoch: u64) -> NetCommand {
    NetCommand::HttpGet {
        id: scope.fence(&format!("settings:telemetry:{epoch}:read")),
        path: scope.path("/api/settings/telemetry"),
    }
}

pub(super) fn telemetry_save_command(
    scope: &HostScope,
    epoch: u64,
    path: String,
    input: &TelemetrySettingsUpdate,
) -> NetCommand {
    NetCommand::HttpPut {
        id: scope.fence(&format!("settings:telemetry:{epoch}:save")),
        path,
        body: serde_json::to_value(input).ok(),
    }
}

pub(super) fn telemetry_feedback_command(
    scope: &HostScope,
    epoch: u64,
    path: String,
    input: &TelemetryFeedback,
) -> NetCommand {
    NetCommand::HttpPost {
        id: scope.fence(&format!("settings:telemetry:{epoch}:feedback")),
        path,
        body: serde_json::to_value(input).ok(),
    }
}

impl AppState {
    /// Load the chosen host's telemetry settings once until a reset (host/leave/auth).
    pub fn settings_ensure_telemetry(&mut self) {
        if !self.settings_live() {
            return;
        }
        let telemetry = &mut self.settings.telemetry;
        if telemetry.loaded || telemetry.loading {
            return;
        }
        telemetry.loading = true;
        let epoch = telemetry.epoch;
        let cmd = telemetry_read_command(&self.settings.host, epoch);
        self.settings_send(cmd);
    }

    /// Typing in the project key field marks a new edit; it saves on blur/Enter.
    pub fn settings_telemetry_key_changed(&mut self) {
        let telemetry = &mut self.settings.telemetry;
        if telemetry.loaded {
            telemetry.revision = telemetry.revision.wrapping_add(1);
        }
    }

    /// Commit the key field on blur/Enter, as `@blur="save('telemetry.key')"` does.
    pub fn settings_telemetry_apply_key(&mut self) {
        self.settings_save_telemetry();
    }

    pub fn settings_telemetry_set_host(&mut self, host: TelemetryHost) {
        if !self.settings.telemetry.loaded || self.settings.telemetry.host == host {
            return;
        }
        self.settings.telemetry.host = host;
        self.settings.telemetry.revision = self.settings.telemetry.revision.wrapping_add(1);
        self.settings_save_telemetry();
    }

    pub fn settings_telemetry_set_enabled(&mut self, on: bool) {
        let telemetry = &self.settings.telemetry;
        if !telemetry.loaded || telemetry.enabled == on {
            return;
        }
        if on && !telemetry.can_enable() {
            return;
        }
        let telemetry = &mut self.settings.telemetry;
        telemetry.enabled = on;
        telemetry.revision = telemetry.revision.wrapping_add(1);
        self.settings_save_telemetry();
    }

    /// Save the current draft to the pinned host, one request at a time.
    pub fn settings_save_telemetry(&mut self) {
        if !self.settings.telemetry.loaded {
            return;
        }
        if self.conn == ConnState::Demo {
            self.settings_save_telemetry_demo();
            return;
        }
        if !self.settings_live() {
            return;
        }
        {
            let telemetry = &self.settings.telemetry;
            let draft_key = telemetry.trimmed_key();
            if telemetry.enabled == telemetry.saved.enabled
                && draft_key == telemetry.saved.api_key
                && telemetry.host == telemetry.saved.host
            {
                return;
            }
            if telemetry.saving {
                let telemetry = &mut self.settings.telemetry;
                telemetry.queued = true;
                return;
            }
        }
        let pin = self.settings.host.pin();
        let path = match self.settings_host_write_path(&pin, "/api/settings/telemetry") {
            Ok(path) => path,
            Err(error) => {
                let telemetry = &mut self.settings.telemetry;
                telemetry.error = Some(error);
                telemetry.queued = false;
                telemetry.adopt_draft();
                return;
            }
        };
        let (input, epoch) = {
            let telemetry = &mut self.settings.telemetry;
            telemetry.error = None;
            telemetry.saving = true;
            telemetry.queued = false;
            telemetry.in_flight_revision = telemetry.revision;
            (telemetry.draft_update(), telemetry.epoch)
        };
        let cmd = telemetry_save_command(&self.settings.host, epoch, path, &input);
        self.settings_send(cmd);
    }

    fn settings_save_telemetry_demo(&mut self) {
        let telemetry = &mut self.settings.telemetry;
        let api_key = telemetry.trimmed_key();
        let enabled = telemetry.enabled && !api_key.is_empty();
        let turning_on = enabled && !telemetry.saved.enabled;
        let epoch = if enabled {
            match &telemetry.saved.epoch {
                Some(existing) if !turning_on => Some(existing.clone()),
                _ => Some(uuid::new_v4().to_string()),
            }
        } else {
            None
        };
        telemetry.saved = TelemetrySettings {
            enabled,
            api_key,
            host: telemetry.host,
            epoch,
        };
        telemetry.error = None;
        telemetry.saving = false;
        telemetry.queued = false;
        telemetry.adopt_draft();
    }

    /// Send a like/dislike and optional note for the chosen host.
    pub fn settings_send_telemetry_feedback(&mut self, sentiment: Sentiment) {
        let telemetry = &self.settings.telemetry;
        if !telemetry.loaded || telemetry.sending_feedback {
            return;
        }
        if self.conn == ConnState::Demo {
            let accepted = self.settings.telemetry.saved.enabled;
            let telemetry = &mut self.settings.telemetry;
            telemetry.feedback_status = Some(
                if accepted {
                    "Sent."
                } else {
                    "Telemetry is off."
                }
                .into(),
            );
            telemetry.note = TextEdit::new("");
            return;
        }
        if !self.settings_live() {
            return;
        }
        let pin = self.settings.host.pin();
        let path = match self.settings_host_write_path(&pin, "/api/telemetry/feedback") {
            Ok(path) => path,
            Err(error) => {
                self.settings.telemetry.feedback_status = Some(error);
                return;
            }
        };
        let feedback = TelemetryFeedback {
            sentiment,
            feature: None,
            note: self.settings.telemetry.note.text.clone(),
        };
        let epoch = self.settings.telemetry.epoch;
        self.settings.telemetry.sending_feedback = true;
        self.settings.telemetry.feedback_status = None;
        let cmd = telemetry_feedback_command(&self.settings.host, epoch, path, &feedback);
        self.settings_send(cmd);
    }

    /// Handle an admitted `telemetry:` reply from `settings_on_net_reply`.
    pub(super) fn settings_telemetry_on_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(rest) = kind.strip_prefix("telemetry:") else {
            return;
        };
        let mut parts = rest.split(':');
        let Some(epoch) = parts.next().and_then(|part| part.parse::<u64>().ok()) else {
            return;
        };
        if epoch != self.settings.telemetry.epoch {
            return;
        }
        let op = parts.next().unwrap_or_default();
        match op {
            "read" => {
                self.settings.telemetry.loading = false;
                if !ok {
                    self.settings.telemetry.loaded = false;
                    self.settings.telemetry.error =
                        Some(error.unwrap_or_else(|| "Could not read telemetry settings.".into()));
                    return;
                }
                let Some(saved) = result
                    .and_then(|value| serde_json::from_value::<TelemetrySettings>(value).ok())
                else {
                    self.settings.telemetry.error = Some("Invalid telemetry settings.".into());
                    return;
                };
                let telemetry = &mut self.settings.telemetry;
                telemetry.saved = saved;
                telemetry.loaded = true;
                telemetry.error = None;
                telemetry.adopt_draft();
            }
            "save" => {
                self.settings.telemetry.saving = false;
                if !ok {
                    let resend = {
                        let telemetry = &mut self.settings.telemetry;
                        telemetry.error = Some(
                            error.unwrap_or_else(|| "Could not save telemetry settings.".into()),
                        );
                        if telemetry.revision == telemetry.in_flight_revision {
                            telemetry.adopt_draft();
                        }
                        let resend = telemetry.queued;
                        telemetry.queued = false;
                        resend
                    };
                    if resend {
                        self.settings_save_telemetry();
                    }
                    return;
                }
                let Some(saved) = result
                    .and_then(|value| serde_json::from_value::<TelemetrySettings>(value).ok())
                else {
                    let telemetry = &mut self.settings.telemetry;
                    telemetry.error = Some("Invalid telemetry settings.".into());
                    if telemetry.revision == telemetry.in_flight_revision {
                        telemetry.adopt_draft();
                    }
                    return;
                };
                let local = self.settings.host.selected().is_none();
                if local {
                    self.usage_telemetry_apply_local(&saved);
                }
                let (has_newer, queued) = {
                    let telemetry = &mut self.settings.telemetry;
                    telemetry.saved = saved;
                    telemetry.error = None;
                    let has_newer = telemetry.revision != telemetry.in_flight_revision;
                    if !has_newer {
                        telemetry.loaded = true;
                        telemetry.adopt_draft();
                    }
                    let queued = telemetry.queued;
                    telemetry.queued = false;
                    (has_newer, queued)
                };
                if has_newer && queued {
                    self.settings_save_telemetry();
                }
            }
            "feedback" => {
                self.settings.telemetry.sending_feedback = false;
                if !ok {
                    self.settings.telemetry.feedback_status =
                        Some(error.unwrap_or_else(|| "Could not send feedback.".into()));
                    return;
                }
                let accepted = result
                    .and_then(|value| serde_json::from_value::<TelemetryAccepted>(value).ok())
                    .map(|accepted| accepted.accepted);
                let telemetry = &mut self.settings.telemetry;
                telemetry.feedback_status = Some(match accepted {
                    Some(true) => "Sent.".into(),
                    Some(false) => "Telemetry is off.".into(),
                    None => "Could not send feedback.".into(),
                });
                if accepted.is_some() {
                    telemetry.note = TextEdit::new("");
                }
            }
            _ => {}
        }
    }
}
