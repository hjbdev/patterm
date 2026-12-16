//! Harness presets and installed-harness status: the per-harness catalogue, model discovery,
//! preset editing (including clearing a default), and host-pinned saves.

use patterm_protocol::harnesses::{
    HarnessId, HarnessInstallation, HarnessPreset, HarnessPresetSettings, HarnessStatus,
};
use rune::TextEdit;
use serde_json::Value;

use super::{
    AppState, CUSTOM_MODEL, ConnState, PresetEditor, SettingsConfirm, SettingsUiState,
    harness_label,
};
use crate::net::NetCommand;
use crate::state::hosts::{HostList, HostPin};
use crate::state::{Tab, uuid};

#[derive(Default)]
pub struct PresetUiState {
    /// Incremented for each save. A save reply older than the newest is ignored.
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessStatusInfo {
    pub text: String,
    pub warning: bool,
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn models_refreshed_label(
    catalog: Option<&patterm_protocol::harnesses::HarnessProviderCatalog>,
) -> String {
    let Some(day) = catalog
        .and_then(|entry| entry.refreshed_at.as_deref())
        .and_then(medium_date)
    else {
        return "Models never refreshed".into();
    };
    format!("Models updated {day}")
}

/// `YYYY-MM-DD` from an ISO timestamp as Vue's `dateStyle: 'medium'` renders it, such as
/// `10 Dec 2026`. An unreadable timestamp leaves the catalogue looking never refreshed.
fn medium_date(value: &str) -> Option<String> {
    let date = value.get(0..10)?;
    if date.get(4..5) != Some("-") || date.get(7..8) != Some("-") {
        return None;
    }
    let year = date.get(0..4)?;
    let month = date.get(5..7)?;
    let day = date.get(8..10)?;
    if !year.bytes().all(|byte| byte.is_ascii_digit())
        || !month.bytes().all(|byte| byte.is_ascii_digit())
        || !day.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let month: usize = month.parse().ok()?;
    let day: u8 = day.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(format!("{day} {} {year}", MONTHS[month - 1]))
}

impl SettingsUiState {
    pub fn harness_installation(&self, harness: HarnessId) -> Option<&HarnessInstallation> {
        self.harnesses
            .iter()
            .find(|installation| installation.harness == harness)
    }

    /// The line under a harness heading: `Not discovered`, or its installed version and when
    /// its models were last refreshed.
    pub fn harness_status_line(&self, harness: HarnessId) -> HarnessStatusInfo {
        let Some(installation) = self.harness_installation(harness) else {
            return HarnessStatusInfo {
                text: "Not discovered".into(),
                warning: true,
            };
        };
        if installation.status != HarnessStatus::Available {
            return HarnessStatusInfo {
                text: "Not discovered".into(),
                warning: true,
            };
        }
        let installed = installation
            .version
            .as_deref()
            .filter(|version| !version.is_empty())
            .map_or_else(
                || "Installed".to_owned(),
                |version| format!("Version {version}"),
            );
        let refreshed = models_refreshed_label(self.catalog.providers.get(harness));
        HarnessStatusInfo {
            text: format!("{installed} · {refreshed}"),
            warning: false,
        }
    }

    pub fn harness_catalog_error(&self, harness: HarnessId) -> Option<String> {
        self.catalog
            .providers
            .get(harness)
            .and_then(|entry| entry.error.clone())
    }

    pub fn harness_supports_service_tier(&self, harness: HarnessId) -> bool {
        self.harness_installation(harness)
            .and_then(|installation| installation.capabilities.as_ref())
            .map_or_else(
                || harness.supports_service_tier(),
                |capabilities| capabilities.features.service_tier,
            )
    }
}

impl AppState {
    fn settings_presets_write_path(&mut self, pin: &HostPin, path: &str) -> Option<String> {
        let remote_down = pin.host.is_some() && !self.settings_live();
        let target = self
            .host_write_path(HostList::Connected, &self.settings.host, pin, path)
            .filter(|_| !remote_down);
        if target.is_none() {
            self.settings.error = Some(match pin.host.as_deref() {
                Some(host) if self.settings.host.holds(pin) => {
                    format!("{host} isn't connected, so nothing was changed.")
                }
                _ => "Settings moved to another host, so nothing was changed.".into(),
            });
        }
        target
    }

    fn presets_write_target(&mut self, pin: &HostPin) -> Option<String> {
        if self.conn == ConnState::Live {
            if !self.settings_live() {
                self.settings.error = Some("Reconnect before changing harness presets.".into());
                return None;
            }
            if !self.settings.host.holds(pin) {
                self.settings.error = Some("Settings moved to another host, so nothing was changed.".into());
                return None;
            }
            if !self.settings.presets_loaded {
                self.settings.error =
                    Some("Still loading harness presets — retrying from server".into());
                self.settings_get("presets", "/api/settings/harness-presets");
                return None;
            }
            return self.settings_presets_write_path(pin, "/api/settings/harness-presets");
        }
        if self.conn == ConnState::Demo && pin.host.is_none() {
            return Some("/api/settings/harness-presets".into());
        }
        self.settings.error = Some("Reconnect before changing harness presets.".into());
        None
    }

    fn send_presets_save(&mut self, path: String) {
        self.settings.preset_ui.revision = self.settings.preset_ui.revision.wrapping_add(1);
        let revision = self.settings.preset_ui.revision;
        if self.conn != ConnState::Live {
            return;
        }
        let body = serde_json::to_value(&self.settings.presets).ok();
        self.settings_send(NetCommand::HttpPut {
            id: self
                .settings
                .host
                .fence(&format!("settings:presets_save:{revision}")),
            path,
            body,
        });
    }

    pub(super) fn settings_apply_presets(&mut self, presets: HarnessPresetSettings) {
        let harness = self.shell.launch_harness;
        let local_launch = self.settings.host.selected().is_none() && self.launch_target_host().is_none();
        let selected = local_launch
            .then(|| {
                self.settings
                    .selected_launch_profile(harness, self.shell.launch_preset)
                    .id
            })
            .flatten();
        self.settings.presets = presets;
        if let Some(id) = selected {
            self.shell.launch_preset = self
                .settings
                .launch_profiles(harness)
                .iter()
                .position(|profile| profile.id.as_ref() == Some(&id))
                .unwrap_or(0);
        }
        self.settings.presets_loaded = true;
    }

    /// Settings › Harnesses › Discover models: asks every installed CLI for its current list
    /// (`POST /api/harnesses/models/refresh`) on the pinned host.
    pub fn settings_refresh_models(&mut self) {
        if self.settings.models_refreshing {
            return;
        }
        self.settings.error = None;
        if self.conn == ConnState::Demo {
            return;
        }
        if self.conn != ConnState::Live || !self.settings_live() {
            self.settings.error = Some("Reconnect before discovering models.".into());
            return;
        }
        let pin = self.settings.host.pin();
        let Some(path) = self.settings_presets_write_path(&pin, "/api/harnesses/models/refresh")
        else {
            return;
        };
        self.settings.models_refreshing = true;
        self.settings_send(NetCommand::HttpPost {
            id: self.settings.host.fence("settings:models_refresh"),
            path,
            body: None,
        });
    }

    pub fn settings_make_default_preset(&mut self, id: &str) {
        let Some(harness) = self
            .settings
            .presets
            .presets
            .iter()
            .find(|preset| preset.id == id)
            .map(|preset| preset.harness)
        else {
            return;
        };
        let pin = self.settings.host.pin();
        let Some(path) = self.presets_write_target(&pin) else {
            return;
        };
        self.settings
            .presets
            .default_preset_id_by_harness
            .set(harness, Some(id.to_owned()));
        self.send_presets_save(path);
    }

    pub fn settings_add_preset(&mut self, harness: HarnessId) {
        // Vue starts a new profile on the first catalogued model, or on the
        // CLI's own when nothing is listed, and makes the first one default.
        let model_choice = self
            .settings
            .models_for(harness)
            .first()
            .map(|model| model.id.clone())
            .unwrap_or_default();
        let first = !self
            .settings
            .presets
            .presets
            .iter()
            .any(|preset| preset.harness == harness);
        self.settings.preset_editor = Some(PresetEditor {
            id: None,
            harness,
            name: TextEdit::new(""),
            model_choice,
            model_combo: Default::default(),
            custom_model: TextEdit::new(""),
            reasoning: String::new(),
            reasoning_combo: Default::default(),
            service_tier: String::new(),
            service_tier_combo: Default::default(),
            make_default: first,
            error: None,
            pin: self.settings.host.pin(),
        });
    }

    pub fn settings_edit_preset(&mut self, id: &str) {
        let (harness, name, model, reasoning, service_tier) = {
            let Some(preset) = self
                .settings
                .presets
                .presets
                .iter()
                .find(|preset| preset.id == id)
            else {
                return;
            };
            (
                preset.harness,
                preset.name.clone(),
                preset.model.clone(),
                preset.reasoning.clone().unwrap_or_default(),
                preset.service_tier.clone().unwrap_or_default(),
            )
        };
        let is_default = self
            .settings
            .presets
            .default_preset_id_by_harness
            .get(harness)
            == Some(id);
        // A model the cache no longer lists stays editable as a custom ID.
        let known = model.as_deref().is_some_and(|id| {
            self.settings
                .models_for(harness)
                .iter()
                .any(|model| model.id == id)
        });
        let (model_choice, custom_model) = match model {
            None => (String::new(), String::new()),
            Some(id) if known => (id, String::new()),
            Some(id) => (CUSTOM_MODEL.to_owned(), id),
        };
        self.settings.preset_editor = Some(PresetEditor {
            id: Some(id.to_owned()),
            harness,
            name: TextEdit::new(name),
            model_choice,
            model_combo: Default::default(),
            custom_model: TextEdit::new(custom_model),
            reasoning,
            reasoning_combo: Default::default(),
            service_tier,
            service_tier_combo: Default::default(),
            make_default: is_default,
            error: None,
            pin: self.settings.host.pin(),
        });
    }

    /// A new preset switches harness: start on that CLI's first catalogued model.
    pub fn settings_preset_harness_chosen(&mut self, harness: HarnessId) {
        let model = self
            .settings
            .models_for(harness)
            .first()
            .map(|entry| entry.id.clone())
            .unwrap_or_default();
        let first = !self
            .settings
            .presets
            .presets
            .iter()
            .any(|preset| preset.harness == harness);
        if let Some(ed) = self.settings.preset_editor.as_mut() {
            ed.harness = harness;
            ed.model_choice = model;
            ed.custom_model = TextEdit::new("");
            ed.reasoning.clear();
            ed.service_tier.clear();
            ed.error = None;
            ed.make_default = first;
        }
    }

    pub fn settings_preset_model_chosen(&mut self, value: &str) {
        let Some(ed) = self.settings.preset_editor.as_ref() else {
            return;
        };
        let harness = ed.harness;
        let model = (value != CUSTOM_MODEL && !value.is_empty()).then_some(value);
        let offered = self.settings.reasoning_levels(harness, model);
        let Some(ed) = self.settings.preset_editor.as_mut() else {
            return;
        };
        ed.model_choice = value.to_owned();
        ed.error = None;
        if value.is_empty() {
            ed.reasoning.clear();
            ed.service_tier.clear();
        } else if !ed.reasoning.is_empty() && !offered.iter().any(|level| level == &ed.reasoning) {
            ed.reasoning.clear();
        }
    }

    pub fn settings_preset_reasoning_chosen(&mut self, value: &str) {
        if let Some(ed) = self.settings.preset_editor.as_mut() {
            ed.reasoning = value.to_owned();
            ed.error = None;
        }
    }

    pub fn settings_preset_service_tier_chosen(&mut self, value: &str) {
        if let Some(ed) = self.settings.preset_editor.as_mut() {
            ed.service_tier = value.to_owned();
            ed.error = None;
        }
    }

    pub fn settings_close_preset_editor(&mut self) {
        self.settings.preset_editor = None;
    }

    pub fn settings_apply_preset_editor(&mut self) {
        let Some(ed) = self.settings.preset_editor.as_ref() else {
            return;
        };
        // Copy the draft out so the validations can report through `&mut self`.
        let (id, harness, make_default) = (ed.id.clone(), ed.harness, ed.make_default);
        let pin = ed.pin.clone();
        let (raw_name, model_choice) = (ed.name.text.clone(), ed.model_choice.clone());
        let custom_model = ed.custom_model.text.clone();
        let raw_reasoning = ed.reasoning.clone();
        let raw_service_tier = ed.service_tier.clone();
        let name = raw_name.trim().to_owned();
        if name.is_empty() {
            return self.preset_editor_error("Give the preset a name.".into());
        }
        let model = match model_choice.as_str() {
            "" => None,
            CUSTOM_MODEL => {
                let custom = custom_model.trim().to_owned();
                if custom.is_empty() {
                    return self.preset_editor_error("Enter a custom model ID.".into());
                }
                Some(custom)
            }
            id => Some(id.to_owned()),
        };
        let reasoning = Some(raw_reasoning.trim().to_owned()).filter(|level| !level.is_empty());
        if reasoning.is_some() && model.is_none() {
            return self.preset_editor_error("Reasoning needs a model.".into());
        }
        if let (Some(model_id), Some(level)) = (model.as_deref(), reasoning.as_deref()) {
            let offered = self.settings.reasoning_levels(harness, Some(model_id));
            if !offered.is_empty() && !offered.iter().any(|entry| entry == level) {
                return self.preset_editor_error(format!(
                    "{} doesn't offer {level} reasoning.",
                    self.settings.model_display(harness, Some(model_id))
                ));
            }
        }
        let service_tier = if self.settings.harness_supports_service_tier(harness) {
            Some(raw_service_tier.trim().to_owned()).filter(|tier| !tier.is_empty())
        } else {
            None
        };
        if self.settings.presets.presets.iter().any(|preset| {
            preset.harness == harness
                && Some(&preset.id) != id.as_ref()
                && preset.name.to_lowercase() == name.to_lowercase()
        }) {
            return self.preset_editor_error(format!(
                "{} already has a preset called {name}.",
                harness_label(harness)
            ));
        }
        let Some(path) = self.presets_write_target(&pin) else {
            let message = self
                .settings
                .error
                .clone()
                .unwrap_or_else(|| "Could not save the preset.".into());
            return self.preset_editor_error(message);
        };
        self.settings.preset_editor = None;
        let id = match id {
            Some(id) => {
                if let Some(preset) = self
                    .settings
                    .presets
                    .presets
                    .iter_mut()
                    .find(|preset| preset.id == id)
                {
                    preset.name = name;
                    preset.model = model;
                    preset.reasoning = reasoning;
                    preset.service_tier = service_tier;
                }
                id
            }
            None => {
                let id = format!("preset_{}", uuid::new_v4());
                self.settings.presets.presets.push(HarnessPreset {
                    id: id.clone(),
                    harness,
                    name,
                    model,
                    reasoning,
                    service_tier,
                    look: None,
                });
                id
            }
        };
        if make_default {
            self.settings
                .presets
                .default_preset_id_by_harness
                .set(harness, Some(id));
        } else if self
            .settings
            .presets
            .default_preset_id_by_harness
            .get(harness)
            == Some(id.as_str())
        {
            self.settings
                .presets
                .default_preset_id_by_harness
                .set(harness, None);
        }
        self.send_presets_save(path);
    }

    fn preset_editor_error(&mut self, error: String) {
        if let Some(ed) = self.settings.preset_editor.as_mut() {
            ed.error = Some(error);
        }
    }

    pub(super) fn settings_delete_preset(&mut self, id: &str) {
        let Some(harness) = self
            .settings
            .presets
            .presets
            .iter()
            .find(|preset| preset.id == id)
            .map(|preset| preset.harness)
        else {
            return;
        };
        let pin = self.settings.host.pin();
        let Some(path) = self.presets_write_target(&pin) else {
            return;
        };
        self.settings
            .presets
            .presets
            .retain(|preset| preset.id != id);
        self.settings.preset_editor = None;
        if self
            .settings
            .presets
            .default_preset_id_by_harness
            .get(harness)
            == Some(id)
        {
            let next = self
                .settings
                .presets
                .presets
                .iter()
                .find(|preset| preset.harness == harness)
                .map(|preset| preset.id.clone());
            self.settings
                .presets
                .default_preset_id_by_harness
                .set(harness, next);
        }
        self.send_presets_save(path);
    }

    /// Handles revision-tagged preset saves. Returns true when `kind` belongs to presets saving.
    pub(super) fn settings_presets_on_reply(
        &mut self,
        kind: &str,
        fenced: bool,
        ok: bool,
        result: Option<&Value>,
        error: Option<&str>,
    ) -> bool {
        let Some(rest) = kind.strip_prefix("presets_save:") else {
            return false;
        };
        if !fenced {
            return true;
        }
        let Ok(revision) = rest.parse::<u64>() else {
            return true;
        };
        if revision != self.settings.preset_ui.revision {
            return true;
        }
        if ok {
            let Some(presets) = result.and_then(|value| {
                serde_json::from_value::<HarnessPresetSettings>(value.clone()).ok()
            }) else {
                self.settings.error = Some("Invalid harness presets".into());
                return true;
            };
            self.settings_apply_presets(presets);
            if self.settings.host.selected().is_some() {
                self.reset_mention_presets();
            }
            if self.tab == Tab::Settings {
                self.shell.feedback = Some((crate::state::shell::Feedback::Saved, None));
            }
        } else {
            self.settings.error = Some(
                error
                    .filter(|message| !message.is_empty())
                    .unwrap_or("Settings request failed")
                    .to_owned(),
            );
            if self.settings_live() {
                self.settings_get("presets", "/api/settings/harness-presets");
            }
        }
        true
    }

    /// A host switch, reconnect or sign-in change closes the pinned preset editor and voids
    /// replies to saves sent before it, so nothing replays.
    pub(super) fn settings_presets_reset_pending(&mut self) {
        let st = &mut self.settings;
        st.preset_editor = None;
        if matches!(st.confirm, Some(SettingsConfirm::DeletePreset { .. })) {
            st.confirm = None;
        }
        st.models_refreshing = false;
        st.preset_ui.revision = st.preset_ui.revision.wrapping_add(1);
    }
}
