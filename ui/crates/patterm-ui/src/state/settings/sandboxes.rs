//! Settings › Experimental › Sandboxes (Sprites): per-host opt-in, write-only
//! Sprites token management with stranding guard, default placement &
//! concurrency limit (`1..=50`, default `5`), and existing sandboxes list
//! (accessible even when opt-in is disabled).

use patterm_protocol::Bounded;
use patterm_protocol::sandboxes::{
    DEFAULT_MAX_CONCURRENT_SANDBOXES, MAX_CONCURRENT_SANDBOXES_LIMIT, MIN_CONCURRENT_SANDBOXES,
    SandboxSettings, SandboxSettingsView, SandboxTokenUpdate, SandboxWorkspace, SessionPlacement,
};
use rune::TextEdit;
use serde_json::Value;

use crate::net::NetCommand;
use crate::state::hosts::{HostList, HostPin};
use crate::state::sandboxes::{demo_sandbox_workspace, demo_settings_view, parse_sandbox_list};

use super::super::{AppState, ConnState};
use super::{SettingsSection, bounded_value};

/// Confirmation required before replacing or clearing a readable Sprites token
/// while existing or unverified sandboxes remain on the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenForceConfirm {
    Replace { pin: HostPin, count: u32 },
    Clear { pin: HostPin, count: u32 },
}

/// Settings › Experimental › Sandboxes page state.
pub struct SandboxesSettingsState {
    pub view: Option<SandboxSettingsView>,
    pub loading: bool,
    pub saving: bool,
    /// Write-only token input; cleared immediately on save, clear, host change,
    /// section leave, settings leave, or reconnect.
    pub token_input: TextEdit,
    pub token_saving: bool,
    pub token_error: Option<String>,
    pub token_force_confirm: Option<TokenForceConfirm>,
    /// Numeric text field for `max_concurrent` (`1..=50`, default `5`).
    pub max_concurrent_input: TextEdit,
    pub max_concurrent_error: Option<String>,
    /// Existing sandboxes on the selected host (loaded regardless of `enabled`).
    pub sandboxes: Option<Vec<SandboxWorkspace>>,
    pub include_destroyed: bool,
    pub error: Option<String>,
    revision: u64,
    token_revision: u64,
}

impl Default for SandboxesSettingsState {
    fn default() -> Self {
        Self::live()
    }
}

impl SandboxesSettingsState {
    pub fn live() -> Self {
        Self {
            view: None,
            loading: false,
            saving: false,
            token_input: TextEdit::new(""),
            token_saving: false,
            token_error: None,
            token_force_confirm: None,
            max_concurrent_input: TextEdit::new(DEFAULT_MAX_CONCURRENT_SANDBOXES.to_string()),
            max_concurrent_error: None,
            sandboxes: None,
            include_destroyed: false,
            error: None,
            revision: 0,
            token_revision: 0,
        }
    }

    pub fn demo() -> Self {
        let mut st = Self::live();
        let view = demo_settings_view(false, false, 1, 1);
        st.max_concurrent_input = TextEdit::new(
            bounded_value(&view.settings.max_concurrent).to_string(),
        );
        st.view = Some(view);
        st.sandboxes = Some(vec![demo_sandbox_workspace()]);
        st
    }

    /// Clear any typed secret and transient dialogs when leaving the page or switching hosts.
    pub fn clear_secrets(&mut self) {
        self.token_input = TextEdit::new("");
        self.token_error = None;
        self.token_force_confirm = None;
        self.token_saving = false;
    }

    /// Drop host-scoped state when switching hosts or reconnecting.
    pub fn reset(&mut self) {
        self.clear_secrets();
        self.view = None;
        self.loading = false;
        self.saving = false;
        self.max_concurrent_input = TextEdit::new(DEFAULT_MAX_CONCURRENT_SANDBOXES.to_string());
        self.max_concurrent_error = None;
        self.sandboxes = None;
        self.error = None;
        self.revision = self.revision.wrapping_add(1);
        self.token_revision = self.token_revision.wrapping_add(1);
    }

    pub fn has_modal_open(&self) -> bool {
        self.token_force_confirm.is_some()
    }

    pub fn text_focused(&self) -> bool {
        self.token_input.focused || self.max_concurrent_input.focused
    }

    pub fn has_page_state(&self) -> bool {
        !self.token_input.text.is_empty()
            || self.token_force_confirm.is_some()
            || self.token_saving
    }
}

impl AppState {
    pub(crate) fn settings_sandboxes_read(&mut self) {
        if !self.settings_live() {
            return;
        }
        self.settings.sandboxes.loading = true;
        self.settings.sandboxes.error = None;
        self.settings_send(NetCommand::HttpGet {
            id: self.settings.host.fence("settings:sandboxes:get"),
            path: self.settings.host.path("/api/settings/sandboxes"),
        });
        let list_path = if self.settings.sandboxes.include_destroyed {
            "/api/sandboxes?include_destroyed=true"
        } else {
            "/api/sandboxes?include_destroyed=false"
        };
        self.settings_send(NetCommand::HttpGet {
            id: self.settings.host.fence("settings:sandboxes:list"),
            path: self.settings.host.path(list_path),
        });
    }

    pub(crate) fn settings_ensure_sandboxes(&mut self) {
        if !self.settings_live() {
            return;
        }
        if self.settings.sandboxes.view.is_none() && !self.settings.sandboxes.loading {
            self.settings_sandboxes_read();
        }
    }

    fn settings_sandboxes_write_path(&mut self, pin: &HostPin, path: &str) -> Option<String> {
        let remote_down = pin.host.is_some() && !self.settings_live();
        let target = self
            .host_write_path(HostList::Connected, &self.settings.host, pin, path)
            .filter(|_| !remote_down);
        if target.is_none() {
            self.settings.sandboxes.error = Some(match pin.host.as_deref() {
                Some(host) if self.settings.host.holds(pin) => {
                    format!("{host} isn't connected, so nothing was changed.")
                }
                _ => "Settings moved to another host, so nothing was changed.".into(),
            });
        }
        target
    }

    fn settings_sandboxes_put(&mut self, next: SandboxSettings) {
        let pin = self.settings.host.pin();
        if self.conn == ConnState::Demo && pin.host.is_none() {
            if let Some(view) = self.settings.sandboxes.view.as_mut() {
                view.settings = next.clone();
                view.can_launch_new =
                    view.settings.enabled && view.token_configured && view.token_readable;
                view.effective_default_placement = if view.can_launch_new {
                    view.settings.default_placement
                } else {
                    SessionPlacement::Local
                };
                self.settings.sandboxes.max_concurrent_input =
                    TextEdit::new(bounded_value(&view.settings.max_concurrent).to_string());
                self.sandboxes.local_settings = Some(view.clone());
            }
            self.settings.sandboxes.error = None;
            self.settings.sandboxes.max_concurrent_error = None;
            return;
        }
        let Some(path) = self.settings_sandboxes_write_path(&pin, "/api/settings/sandboxes") else {
            return;
        };
        let rev = self.settings.sandboxes.revision.wrapping_add(1);
        self.settings.sandboxes.revision = rev;
        self.settings.sandboxes.saving = true;
        self.settings.sandboxes.error = None;
        self.settings.sandboxes.max_concurrent_error = None;
        if let Some(view) = self.settings.sandboxes.view.as_mut() {
            view.settings = next.clone();
            view.can_launch_new =
                view.settings.enabled && view.token_configured && view.token_readable;
            view.effective_default_placement = if view.can_launch_new {
                view.settings.default_placement
            } else {
                SessionPlacement::Local
            };
        }
        self.settings_send(NetCommand::HttpPut {
            id: self
                .settings
                .host
                .fence(&format!("settings:sandboxes:save:{rev}")),
            path,
            body: serde_json::to_value(&next).ok(),
        });
    }

    /// Toggle Experimental › Sandboxes opt-in for the selected host.
    pub fn settings_sandboxes_toggle_enabled(&mut self) {
        let Some(view) = self.settings.sandboxes.view.as_ref() else {
            return;
        };
        if !view.supported {
            return;
        }
        let mut next = view.settings.clone();
        next.enabled = !next.enabled;
        self.settings_sandboxes_put(next);
    }

    /// Set the host's default placement when sandboxes are enabled and configured.
    pub fn settings_sandboxes_set_default_placement(&mut self, placement: SessionPlacement) {
        let Some(view) = self.settings.sandboxes.view.as_ref() else {
            return;
        };
        if !view.supported || view.settings.default_placement == placement {
            return;
        }
        let mut next = view.settings.clone();
        next.default_placement = placement;
        self.settings_sandboxes_put(next);
    }

    /// Step concurrency limit (`1..=50`).
    pub fn settings_sandboxes_step_concurrency(&mut self, delta: i32) {
        let Some(view) = self.settings.sandboxes.view.as_ref() else {
            return;
        };
        if !view.supported {
            return;
        }
        let min = i32::try_from(view.max_concurrent_min).unwrap_or(i32::from(MIN_CONCURRENT_SANDBOXES));
        let max = i32::try_from(view.max_concurrent_max).unwrap_or(i32::from(MAX_CONCURRENT_SANDBOXES_LIMIT));
        let cur = i32::from(bounded_value(&view.settings.max_concurrent));
        let target = (cur + delta).clamp(min, max) as u8;
        self.settings_sandboxes_set_concurrency(target);
    }

    /// Parse and apply the concurrency text field (on Enter or blur).
    pub fn settings_sandboxes_apply_concurrency_input(&mut self) {
        let Some(view) = self.settings.sandboxes.view.as_ref() else {
            return;
        };
        if !view.supported {
            return;
        }
        let raw = self.settings.sandboxes.max_concurrent_input.text.trim();
        let min = view.max_concurrent_min;
        let max = view.max_concurrent_max;
        match raw.parse::<u32>() {
            Ok(v) if (min..=max).contains(&v) => {
                let target = v as u8;
                if target != bounded_value(&view.settings.max_concurrent) {
                    self.settings_sandboxes_set_concurrency(target);
                } else {
                    self.settings.sandboxes.max_concurrent_error = None;
                }
            }
            _ => {
                self.settings.sandboxes.max_concurrent_error =
                    Some(format!("Enter a whole number between {min} and {max}."));
            }
        }
    }

    fn settings_sandboxes_set_concurrency(&mut self, target: u8) {
        let Some(view) = self.settings.sandboxes.view.as_ref() else {
            return;
        };
        let clamped = target.clamp(MIN_CONCURRENT_SANDBOXES, MAX_CONCURRENT_SANDBOXES_LIMIT);
        let mut next = view.settings.clone();
        next.max_concurrent = Bounded::new(clamped);
        self.settings.sandboxes.max_concurrent_input = TextEdit::new(clamped.to_string());
        self.settings_sandboxes_put(next);
    }

    /// Toggle whether destroyed sandboxes appear in the Existing sandboxes list.
    pub fn settings_sandboxes_toggle_include_destroyed(&mut self) {
        self.settings.sandboxes.include_destroyed = !self.settings.sandboxes.include_destroyed;
        if self.conn == ConnState::Live {
            self.settings_sandboxes_read();
        }
    }

    /// Save or replace the host's write-only Sprites token.
    ///
    /// Replacing a *readable* token while existing sandboxes remain asks for explicit
    /// confirmation (`force: true`) so active Sprites aren't accidentally stranded.
    /// Replacing an *unreadable* token (e.g. after vault key rotation) proceeds
    /// directly without `force` to rescue existing sandboxes.
    pub fn settings_sandboxes_save_token(&mut self) {
        if self.settings.sandboxes.token_saving {
            return;
        }
        let trimmed = self.settings.sandboxes.token_input.text.trim().to_owned();
        if trimmed.is_empty() {
            self.settings.sandboxes.token_error = Some("Enter a Sprites token first.".into());
            return;
        }
        let Some(view) = self.settings.sandboxes.view.as_ref() else {
            return;
        };
        if !view.supported {
            return;
        }
        if view.token_configured && view.token_readable && view.existing_sandboxes_count > 0 {
            self.settings.sandboxes.token_force_confirm = Some(TokenForceConfirm::Replace {
                pin: self.settings.host.pin(),
                count: view.existing_sandboxes_count,
            });
            return;
        }
        self.settings_sandboxes_send_token_put(trimmed, false, self.settings.host.pin());
    }

    /// Request removing the host's write-only Sprites token.
    pub fn settings_sandboxes_clear_token(&mut self) {
        if self.settings.sandboxes.token_saving {
            return;
        }
        let Some(view) = self.settings.sandboxes.view.as_ref() else {
            return;
        };
        if !view.token_configured {
            return;
        }
        if view.existing_sandboxes_count > 0 {
            self.settings.sandboxes.token_force_confirm = Some(TokenForceConfirm::Clear {
                pin: self.settings.host.pin(),
                count: view.existing_sandboxes_count,
            });
            return;
        }
        self.settings_sandboxes_send_token_delete(false, self.settings.host.pin());
    }

    pub fn settings_sandboxes_cancel_token_confirm(&mut self) {
        self.settings.sandboxes.token_force_confirm = None;
    }

    pub fn settings_sandboxes_confirm_token_force(&mut self) {
        let Some(confirm) = self.settings.sandboxes.token_force_confirm.take() else {
            return;
        };
        match confirm {
            TokenForceConfirm::Replace { pin, .. } => {
                let trimmed = self.settings.sandboxes.token_input.text.trim().to_owned();
                if trimmed.is_empty() {
                    self.settings.sandboxes.token_error =
                        Some("Enter a Sprites token first.".into());
                    return;
                }
                self.settings_sandboxes_send_token_put(trimmed, true, pin);
            }
            TokenForceConfirm::Clear { pin, .. } => {
                self.settings_sandboxes_send_token_delete(true, pin);
            }
        }
    }

    fn settings_sandboxes_send_token_put(&mut self, token: String, force: bool, pin: HostPin) {
        if self.conn == ConnState::Demo && pin.host.is_none() {
            self.settings.sandboxes.token_input = TextEdit::new("");
            self.settings.sandboxes.token_error = None;
            if let Some(view) = self.settings.sandboxes.view.as_mut() {
                view.token_configured = true;
                view.token_readable = true;
                view.token_updated_at = Some("2026-12-23T20:10:00Z".into());
                view.can_launch_new = view.settings.enabled;
                view.effective_default_placement = if view.can_launch_new {
                    view.settings.default_placement
                } else {
                    SessionPlacement::Local
                };
                self.sandboxes.local_settings = Some(view.clone());
            }
            return;
        }
        let Some(path) = self.settings_sandboxes_write_path(&pin, "/api/settings/sandboxes/token")
        else {
            return;
        };
        let rev = self.settings.sandboxes.token_revision.wrapping_add(1);
        self.settings.sandboxes.token_revision = rev;
        self.settings.sandboxes.token_saving = true;
        self.settings.sandboxes.token_error = None;
        let payload = SandboxTokenUpdate {
            token: Some(token),
            force,
        };
        self.settings_send(NetCommand::HttpPut {
            id: self
                .settings
                .host
                .fence(&format!("settings:sandboxes:token_put:{rev}")),
            path,
            body: serde_json::to_value(&payload).ok(),
        });
    }

    fn settings_sandboxes_send_token_delete(&mut self, force: bool, pin: HostPin) {
        if self.conn == ConnState::Demo && pin.host.is_none() {
            self.settings.sandboxes.token_input = TextEdit::new("");
            self.settings.sandboxes.token_error = None;
            if let Some(view) = self.settings.sandboxes.view.as_mut() {
                view.token_configured = false;
                view.token_readable = false;
                view.token_updated_at = None;
                view.can_launch_new = false;
                view.effective_default_placement = SessionPlacement::Local;
                self.sandboxes.local_settings = Some(view.clone());
            }
            return;
        }
        let base = if force {
            "/api/settings/sandboxes/token?force=true"
        } else {
            "/api/settings/sandboxes/token"
        };
        let Some(path) = self.settings_sandboxes_write_path(&pin, base) else {
            return;
        };
        let rev = self.settings.sandboxes.token_revision.wrapping_add(1);
        self.settings.sandboxes.token_revision = rev;
        self.settings.sandboxes.token_saving = true;
        self.settings.sandboxes.token_error = None;
        self.settings_send(NetCommand::HttpDelete {
            id: self
                .settings
                .host
                .fence(&format!("settings:sandboxes:token_del:{rev}")),
            path,
        });
    }

    /// Open Settings › Experimental › Sandboxes pinned to the target host (or this host).
    pub fn open_sandbox_settings_for_launch_target(&mut self) {
        let host = self.launch_target_host();
        self.open_settings(SettingsSection::Sandboxes);
        if self.settings.host.selected() != host.as_deref() {
            self.settings_choose_host(host);
        }
    }

    pub(super) fn settings_sandboxes_on_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let rest = kind.strip_prefix("sandboxes:").unwrap_or(kind);
        let is_local = self.settings.host.selected().is_none();

        if rest == "get" {
            self.settings.sandboxes.loading = false;
            if ok
                && let Some(view) = result
                    .and_then(|v| serde_json::from_value::<SandboxSettingsView>(v).ok())
            {
                self.settings.sandboxes.max_concurrent_input =
                    TextEdit::new(bounded_value(&view.settings.max_concurrent).to_string());
                self.settings.sandboxes.max_concurrent_error = None;
                self.settings.sandboxes.error = None;
                if is_local {
                    if !view.supported || !view.settings.enabled {
                        self.latch_active_sandbox_launch();
                    }
                    self.sandboxes.local_settings = Some(view.clone());
                }
                self.settings.sandboxes.view = Some(view);
            } else {
                self.settings.sandboxes.error = Some(
                    error.unwrap_or_else(|| {
                        "This host does not support Sprites sandboxes or did not answer.".into()
                    }),
                );
            }
            return;
        }

        if rest == "list" {
            if ok
                && let Some(list) = result.and_then(parse_sandbox_list)
            {
                for ws in &list {
                    self.sandboxes.upsert_workspace(ws.clone());
                }
                self.settings.sandboxes.sandboxes = Some(list);
            } else if self.settings.sandboxes.sandboxes.is_none() {
                self.settings.sandboxes.sandboxes = Some(Vec::new());
            }
            return;
        }

        if let Some(rev_str) = rest.strip_prefix("save:") {
            if rev_str.parse::<u64>().ok() != Some(self.settings.sandboxes.revision) {
                return;
            }
            self.settings.sandboxes.saving = false;
            if ok
                && let Some(view) = result
                    .and_then(|v| serde_json::from_value::<SandboxSettingsView>(v).ok())
            {
                self.settings.sandboxes.max_concurrent_input =
                    TextEdit::new(bounded_value(&view.settings.max_concurrent).to_string());
                self.settings.sandboxes.error = None;
                if is_local {
                    if !view.supported || !view.settings.enabled {
                        self.latch_active_sandbox_launch();
                    }
                    self.sandboxes.local_settings = Some(view.clone());
                }
                self.settings.sandboxes.view = Some(view);
                if self.tab == super::super::Tab::Settings {
                    self.shell.feedback = Some((super::super::shell::Feedback::Saved, None));
                }
            } else {
                self.settings.sandboxes.error =
                    Some(error.unwrap_or_else(|| "Could not save sandbox settings.".into()));
                self.settings_sandboxes_read();
            }
            return;
        }

        if let Some(rev_str) = rest.strip_prefix("token_put:") {
            if rev_str.parse::<u64>().ok() != Some(self.settings.sandboxes.token_revision) {
                return;
            }
            self.settings.sandboxes.token_saving = false;
            if ok
                && let Some(view) = result
                    .and_then(|v| serde_json::from_value::<SandboxSettingsView>(v).ok())
            {
                // Never keep the entered token in memory after a successful write.
                self.settings.sandboxes.token_input = TextEdit::new("");
                self.settings.sandboxes.token_error = None;
                self.settings.sandboxes.token_force_confirm = None;
                if is_local {
                    self.sandboxes.local_settings = Some(view.clone());
                }
                self.settings.sandboxes.view = Some(view);
                if self.tab == super::super::Tab::Settings {
                    self.shell.feedback = Some((super::super::shell::Feedback::Saved, None));
                }
            } else {
                self.settings.sandboxes.token_error =
                    Some(error.unwrap_or_else(|| "Could not save Sprites token.".into()));
                self.settings_sandboxes_read();
            }
            return;
        }

        if let Some(rev_str) = rest.strip_prefix("token_del:") {
            if rev_str.parse::<u64>().ok() != Some(self.settings.sandboxes.token_revision) {
                return;
            }
            self.settings.sandboxes.token_saving = false;
            if ok
                && let Some(view) = result
                    .and_then(|v| serde_json::from_value::<SandboxSettingsView>(v).ok())
            {
                self.settings.sandboxes.token_input = TextEdit::new("");
                self.settings.sandboxes.token_error = None;
                self.settings.sandboxes.token_force_confirm = None;
                if is_local {
                    self.sandboxes.local_settings = Some(view.clone());
                }
                self.settings.sandboxes.view = Some(view);
                if self.tab == super::super::Tab::Settings {
                    self.shell.feedback = Some((super::super::shell::Feedback::Saved, None));
                }
            } else {
                self.settings.sandboxes.token_error =
                    Some(error.unwrap_or_else(|| "Could not remove Sprites token.".into()));
                self.settings_sandboxes_read();
            }
        }
    }
}
