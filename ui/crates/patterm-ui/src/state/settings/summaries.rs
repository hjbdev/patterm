//! Auto-summary settings: provider availability, model catalogue, reasoning, connection test,
//! and field-by-field saves against the selected host.

use std::collections::HashSet;

use patterm_protocol::auto_summaries::{
    AutoSummarySettings, AutoSummarySettingsPatch, SummaryProvider,
};
use patterm_protocol::harnesses::{HarnessId, HarnessModel};
use rune::TextEdit;
use rune_kit::{ComboboxOption, ComboboxState};
use serde_json::{Map, Value, json};

use super::{AppState, ConnState, SummaryProviderState};
use crate::net::NetCommand;
use crate::state::hosts::{HostList, HostPin};
use crate::state::{Tab, uuid};

#[derive(Default)]
pub struct SummaryUiState {
    /// The last setting confirmed by the server (or the demo fixture).
    pub saved: Option<AutoSummarySettings>,
    pub saving: bool,
    /// The local setting sent with the save now in flight.
    pub sent: Option<AutoSummarySettings>,
    pub sent_pin: Option<HostPin>,
    pub save_revision: u64,
    pub test_running: bool,
    pub test_passed: bool,
    pub test_error: Option<String>,
    pub test_token: Option<String>,
    pub test_pin: Option<HostPin>,
    pub model_combo: ComboboxState,
    pub reasoning_combo: ComboboxState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryModelOption {
    pub id: String,
    pub label: String,
    pub reasoning: Vec<String>,
    pub default_reasoning: Option<String>,
}

fn summary_harness(provider: SummaryProvider) -> HarnessId {
    match provider {
        SummaryProvider::Claude => HarnessId::Claude,
        SummaryProvider::Codex => HarnessId::Codex,
        SummaryProvider::Opencode => HarnessId::OpenCode,
    }
}

fn models_for_provider(
    models: &[HarnessModel],
    provider: SummaryProvider,
) -> Vec<SummaryModelOption> {
    if provider == SummaryProvider::Opencode {
        // OpenCode's summariser calls OpenAI directly, so only openai/ models apply.
        let mut seen = HashSet::new();
        return models
            .iter()
            .filter_map(|model| {
                let id = model.id.strip_prefix("openai/")?;
                if !seen.insert(id.to_owned()) {
                    return None;
                }
                Some(SummaryModelOption {
                    id: id.to_owned(),
                    label: model.label.clone(),
                    reasoning: model.reasoning.clone(),
                    default_reasoning: model.default_reasoning.clone(),
                })
            })
            .collect();
    }
    models
        .iter()
        .map(|model| SummaryModelOption {
            id: model.id.clone(),
            label: model.label.clone(),
            reasoning: model.reasoning.clone(),
            default_reasoning: model.default_reasoning.clone(),
        })
        .collect()
}

/// The fields that differ between two settings, shaped as `AutoSummarySettingsPatch`.
/// Nested models and reasoning carry only the provider fields that changed.
pub(super) fn auto_summary_patch(
    before: &AutoSummarySettings,
    after: &AutoSummarySettings,
) -> Value {
    let mut patch = Map::new();
    if before.enabled != after.enabled {
        patch.insert("enabled".into(), json!(after.enabled));
    }
    if before.provider != after.provider {
        patch.insert("provider".into(), json!(after.provider));
    }
    let mut models = Map::new();
    if before.models.claude != after.models.claude {
        models.insert("claude".into(), json!(after.models.claude));
    }
    if before.models.codex != after.models.codex {
        models.insert("codex".into(), json!(after.models.codex));
    }
    if before.models.opencode != after.models.opencode {
        models.insert("opencode".into(), json!(after.models.opencode));
    }
    if !models.is_empty() {
        patch.insert("models".into(), Value::Object(models));
    }
    let mut reasoning = Map::new();
    if before.reasoning.claude != after.reasoning.claude {
        reasoning.insert(
            "claude".into(),
            after
                .reasoning
                .claude
                .as_ref()
                .map_or(Value::Null, |level| json!(level)),
        );
    }
    if before.reasoning.codex != after.reasoning.codex {
        reasoning.insert(
            "codex".into(),
            after
                .reasoning
                .codex
                .as_ref()
                .map_or(Value::Null, |level| json!(level)),
        );
    }
    if !reasoning.is_empty() {
        patch.insert("reasoning".into(), Value::Object(reasoning));
    }
    if before.interval_seconds != after.interval_seconds {
        patch.insert("intervalSeconds".into(), json!(after.interval_seconds));
    }
    if before.titles != after.titles {
        patch.insert("titles".into(), json!(after.titles));
    }
    Value::Object(patch)
}

fn patch_is_empty(patch: &Value) -> bool {
    patch.as_object().is_none_or(Map::is_empty)
}

fn apply_summary_patch(base: AutoSummarySettings, patch: &Value) -> Option<AutoSummarySettings> {
    if patch_is_empty(patch) {
        return Some(base);
    }
    let patch: AutoSummarySettingsPatch = serde_json::from_value(patch.clone()).ok()?;
    Some(base.merge(patch))
}

impl AppState {
    pub fn summary_loading(&self) -> bool {
        self.settings_live() && !self.settings.auto_summaries_loaded
    }

    pub fn summary_busy(&self) -> bool {
        self.settings.summary_ui.test_running
    }

    pub fn summary_provider_state(
        &self,
        provider: SummaryProvider,
    ) -> Option<&SummaryProviderState> {
        self.settings
            .summary_providers
            .iter()
            .find(|state| state.provider == provider)
    }

    pub fn summary_selected_available(&self) -> bool {
        self.summary_provider_state(self.settings.auto_summaries.provider)
            .is_some_and(|state| state.available)
    }

    pub fn summary_enable_disabled(&self) -> bool {
        self.summary_loading()
            || self.summary_busy()
            || (!self.summary_selected_available() && !self.settings.auto_summaries.enabled)
    }

    pub fn summary_controls_disabled(&self) -> bool {
        self.summary_loading() || self.summary_busy()
    }

    pub fn summary_models(&self) -> Vec<SummaryModelOption> {
        let provider = self.settings.auto_summaries.provider;
        let harness = summary_harness(provider);
        let models = self
            .settings
            .catalog
            .providers
            .get(harness)
            .map_or(&[][..], |entry| entry.models.as_slice());
        models_for_provider(models, provider)
    }

    pub fn summary_model_options(&self) -> Vec<ComboboxOption> {
        let current = self
            .settings
            .auto_summaries
            .models
            .of(self.settings.auto_summaries.provider);
        let models = self.summary_models();
        let mut choices: Vec<ComboboxOption> = models
            .iter()
            .map(|model| ComboboxOption::new(model.id.clone(), model.label.clone()))
            .collect();
        if !models.iter().any(|model| model.id == current) {
            choices.push(ComboboxOption::new(
                current.to_owned(),
                format!("{current} (not listed)"),
            ));
        }
        choices
    }

    pub fn summary_model_label(&self) -> String {
        let current = self
            .settings
            .auto_summaries
            .models
            .of(self.settings.auto_summaries.provider);
        self.summary_models()
            .into_iter()
            .find(|model| model.id == current)
            .map_or_else(|| format!("{current} (not listed)"), |model| model.label)
    }

    pub fn summary_selected_model(&self) -> Option<SummaryModelOption> {
        let current = self
            .settings
            .auto_summaries
            .models
            .of(self.settings.auto_summaries.provider);
        self.summary_models()
            .into_iter()
            .find(|model| model.id == current)
    }

    pub fn summary_reasoning_value(&self) -> Option<&str> {
        match self.settings.auto_summaries.provider {
            SummaryProvider::Claude => self.settings.auto_summaries.reasoning.claude.as_deref(),
            SummaryProvider::Codex => self.settings.auto_summaries.reasoning.codex.as_deref(),
            SummaryProvider::Opencode => None,
        }
    }

    pub fn summary_reasoning_levels(&self) -> Vec<String> {
        self.summary_selected_model()
            .map(|model| model.reasoning)
            .unwrap_or_default()
    }

    pub fn summary_reasoning_choices(&self) -> Vec<ComboboxOption> {
        let current = self.summary_reasoning_value().map(str::to_owned);
        let levels = self.summary_reasoning_levels();
        let selected = self.summary_selected_model();
        let fallback = selected
            .as_ref()
            .and_then(|model| model.default_reasoning.as_deref())
            .map(|level| format!(" ({level})"))
            .unwrap_or_default();
        let mut choices = vec![ComboboxOption::new("", format!("Model default{fallback}"))];
        choices.extend(
            levels
                .iter()
                .map(|level| ComboboxOption::new(level.clone(), level.clone())),
        );
        if let Some(current) = current.filter(|level| !levels.iter().any(|known| known == level)) {
            choices.push(ComboboxOption::new(current.clone(), current));
        }
        choices
    }

    pub fn summary_reasoning_label(&self) -> String {
        let current = self.summary_reasoning_value().unwrap_or("");
        self.summary_reasoning_choices()
            .into_iter()
            .find(|choice| choice.id.as_str() == current)
            .map_or_else(|| current.to_owned(), |choice| choice.label)
    }

    pub fn summary_reasoning_disabled(&self) -> bool {
        self.summary_controls_disabled()
            || (self.summary_reasoning_levels().is_empty()
                && self.summary_reasoning_value().is_none())
    }

    pub fn summary_catalog_error(&self) -> Option<String> {
        let harness = summary_harness(self.settings.auto_summaries.provider);
        self.settings
            .catalog
            .providers
            .get(harness)
            .and_then(|entry| entry.error.as_deref())
            .map(|error| format!("Model list may be out of date: {error}"))
    }

    fn summary_mutation_allowed(&mut self) -> bool {
        if self.conn == ConnState::Live {
            if !self.settings_live() {
                self.settings.error = Some("Reconnect before changing summary settings.".into());
                return false;
            }
            if !self.settings.auto_summaries_loaded {
                self.settings.error =
                    Some("Still loading auto-summary settings — retrying from server".into());
                self.settings_get("auto_summaries", "/api/settings/auto-summaries");
                return false;
            }
            return true;
        }
        if self.conn == ConnState::Demo {
            return true;
        }
        self.settings.error = Some("Reconnect before changing summary settings.".into());
        false
    }

    fn summary_write_path(&mut self, pin: &HostPin, path: &str) -> Option<String> {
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

    fn check_summary_write(&mut self) -> bool {
        if self.conn != ConnState::Live {
            return true;
        }
        let pin = self.settings.host.pin();
        self.summary_write_path(&pin, "/api/settings/auto-summaries")
            .is_some()
    }

    fn finish_summary_change(&mut self, before: &AutoSummarySettings) {
        self.settings.summary_ui.test_passed = false;
        if self.conn == ConnState::Demo {
            self.settings.summary_ui.saved = Some(self.settings.auto_summaries.clone());
            return;
        }
        if self.settings.summary_ui.saved.is_none() {
            self.settings.summary_ui.saved = Some(before.clone());
        }
        self.settings_flush_summary_save();
    }

    pub(super) fn settings_flush_summary_save(&mut self) {
        if self.conn != ConnState::Live {
            self.settings.summary_ui.saved = Some(self.settings.auto_summaries.clone());
            return;
        }
        if !self.settings_live() || self.settings.summary_ui.saving {
            return;
        }
        let Some(saved) = self.settings.summary_ui.saved.clone() else {
            return;
        };
        let patch = auto_summary_patch(&saved, &self.settings.auto_summaries);
        if patch_is_empty(&patch) {
            return;
        }
        let pin = self.settings.host.pin();
        let Some(path) = self.summary_write_path(&pin, "/api/settings/auto-summaries") else {
            return;
        };
        self.settings.summary_ui.saving = true;
        self.settings.summary_ui.sent = Some(self.settings.auto_summaries.clone());
        let revision = self.settings.summary_ui.save_revision.wrapping_add(1);
        self.settings.summary_ui.save_revision = revision;
        self.settings.summary_ui.sent_pin = Some(pin);
        self.settings_send(NetCommand::HttpPut {
            id: self
                .settings
                .host
                .fence(&format!("settings:auto_summaries_save:{revision}")),
            path,
            body: Some(patch),
        });
    }

    pub fn settings_toggle_auto_summaries(&mut self) {
        if !self.summary_mutation_allowed() {
            return;
        }
        let before = self.settings.auto_summaries.clone();
        let enabling = !before.enabled;
        if enabling && !self.summary_selected_available() {
            return;
        }
        if !self.check_summary_write() {
            return;
        }
        self.settings.auto_summaries.enabled = enabling;
        self.finish_summary_change(&before);
    }

    pub fn settings_toggle_summary_titles(&mut self) {
        if !self.summary_mutation_allowed() || !self.check_summary_write() {
            return;
        }
        let before = self.settings.auto_summaries.clone();
        self.settings.auto_summaries.titles = !before.titles;
        self.finish_summary_change(&before);
    }

    pub fn settings_set_summary_provider(&mut self, provider: SummaryProvider) {
        if !self.summary_mutation_allowed() {
            return;
        }
        if self.settings.auto_summaries.provider == provider {
            return;
        }
        if !self.check_summary_write() {
            return;
        }
        let before = self.settings.auto_summaries.clone();
        self.settings.auto_summaries.provider = provider;
        self.settings.summary_model =
            TextEdit::new(self.settings.auto_summaries.models.of(provider));
        self.finish_summary_change(&before);
    }

    pub fn settings_set_summary_interval(&mut self, seconds: u16) {
        if !self.summary_mutation_allowed() {
            return;
        }
        if self.settings.auto_summaries.interval_seconds == seconds {
            return;
        }
        if !self.check_summary_write() {
            return;
        }
        let before = self.settings.auto_summaries.clone();
        self.settings.auto_summaries.interval_seconds = seconds;
        self.finish_summary_change(&before);
    }

    /// A catalogue model choice; a reasoning level the new model does not offer goes back to
    /// the model default, as Vue's `onModelChange` does.
    pub fn settings_set_summary_model(&mut self, id: &str) {
        if !self.summary_mutation_allowed() {
            return;
        }
        let provider = self.settings.auto_summaries.provider;
        let current = self.settings.auto_summaries.models.of(provider).to_owned();
        if current == id {
            return;
        }
        if !self.check_summary_write() {
            return;
        }
        let before = self.settings.auto_summaries.clone();
        match provider {
            SummaryProvider::Claude => self.settings.auto_summaries.models.claude = id.to_owned(),
            SummaryProvider::Codex => self.settings.auto_summaries.models.codex = id.to_owned(),
            SummaryProvider::Opencode => {
                self.settings.auto_summaries.models.opencode = id.to_owned()
            }
        }
        if provider != SummaryProvider::Opencode {
            let current_level = self.summary_reasoning_value().map(str::to_owned);
            if let Some(level) = current_level
                && let Some(model) = self.summary_selected_model()
                && !model.reasoning.iter().any(|offered| offered == &level)
            {
                match provider {
                    SummaryProvider::Claude => self.settings.auto_summaries.reasoning.claude = None,
                    SummaryProvider::Codex => self.settings.auto_summaries.reasoning.codex = None,
                    SummaryProvider::Opencode => {}
                }
            }
        }
        self.settings.summary_model = TextEdit::new(id);
        self.finish_summary_change(&before);
    }

    /// Typing in the model field counts as a draft change, as Vue's watched draft does.
    pub fn settings_note_summary_model_edited(&mut self) {
        self.settings.summary_ui.test_passed = false;
    }

    /// Saves the typed model for the selected provider; an empty field keeps the old one.
    pub fn settings_apply_summary_model(&mut self) {
        if !self.summary_mutation_allowed() {
            return;
        }
        let model = self.settings.summary_model.text.trim().to_owned();
        let a = &self.settings.auto_summaries;
        let current = a.models.of(a.provider).to_owned();
        if model.is_empty() || model == current {
            return;
        }
        if !self.check_summary_write() {
            return;
        }
        let before = self.settings.auto_summaries.clone();
        let provider = self.settings.auto_summaries.provider;
        match provider {
            SummaryProvider::Claude => self.settings.auto_summaries.models.claude = model.clone(),
            SummaryProvider::Codex => self.settings.auto_summaries.models.codex = model.clone(),
            SummaryProvider::Opencode => {
                self.settings.auto_summaries.models.opencode = model.clone()
            }
        }
        self.settings.summary_model = TextEdit::new(model);
        self.finish_summary_change(&before);
    }

    pub fn settings_set_summary_reasoning(&mut self, value: &str) {
        if !self.summary_mutation_allowed() {
            return;
        }
        let provider = self.settings.auto_summaries.provider;
        if provider == SummaryProvider::Opencode {
            return;
        }
        let level = (!value.is_empty()).then(|| value.to_owned());
        let current = self.summary_reasoning_value().map(str::to_owned);
        if current == level {
            return;
        }
        if !self.check_summary_write() {
            return;
        }
        let before = self.settings.auto_summaries.clone();
        match provider {
            SummaryProvider::Claude => self.settings.auto_summaries.reasoning.claude = level,
            SummaryProvider::Codex => self.settings.auto_summaries.reasoning.codex = level,
            SummaryProvider::Opencode => {}
        }
        self.finish_summary_change(&before);
    }

    /// Settings › Auto-summaries › Connection test: one synthetic model request with the
    /// current draft settings (`POST /api/settings/auto-summaries/test`).
    pub fn settings_test_summaries(&mut self) {
        if self.summary_loading()
            || self.settings.summary_ui.test_running
            || !self.summary_selected_available()
        {
            return;
        }
        if self.conn == ConnState::Demo {
            self.settings.summary_ui.test_running = false;
            self.settings.summary_ui.test_passed = true;
            self.settings.summary_ui.test_error = None;
            return;
        }
        if self.conn != ConnState::Live || !self.settings_live() {
            self.settings.summary_ui.test_error =
                Some("Reconnect before testing the summariser.".into());
            return;
        }
        if !self.settings.auto_summaries_loaded {
            self.settings.summary_ui.test_error =
                Some("Still loading auto-summary settings — retrying from server".into());
            self.settings_get("auto_summaries", "/api/settings/auto-summaries");
            return;
        }
        let pin = self.settings.host.pin();
        let Some(path) = self.summary_write_path(&pin, "/api/settings/auto-summaries/test") else {
            return;
        };
        let mut tested = self.settings.auto_summaries.clone();
        let typed = self.settings.summary_model.text.trim();
        if !typed.is_empty() && typed != tested.models.of(tested.provider) {
            match tested.provider {
                SummaryProvider::Claude => tested.models.claude = typed.to_owned(),
                SummaryProvider::Codex => tested.models.codex = typed.to_owned(),
                SummaryProvider::Opencode => tested.models.opencode = typed.to_owned(),
            }
        }
        let body = Some(serde_json::to_value(&tested).unwrap_or(Value::Null));
        let token = uuid::new_v4().to_string();
        self.settings.summary_ui.test_running = true;
        self.settings.summary_ui.test_passed = false;
        self.settings.summary_ui.test_error = None;
        self.settings.summary_ui.test_token = Some(token.clone());
        self.settings.summary_ui.test_pin = Some(pin);
        self.settings_send(NetCommand::HttpPost {
            id: self
                .settings
                .host
                .fence(&format!("settings:auto_summaries_test:{token}")),
            path,
            body,
        });
    }

    fn settings_apply_summary_read(&mut self, read: super::AutoSummariesRead) {
        let previous = self.settings.summary_ui.saved.clone();
        let local = self.settings.auto_summaries.clone();
        let dirty = previous.as_ref().is_none_or(|saved| *saved != local);
        let server = read.settings;
        let merged = if let Some(previous) = previous.filter(|_| dirty) {
            let delta = auto_summary_patch(&previous, &local);
            apply_summary_patch(server.clone(), &delta).unwrap_or_else(|| local.clone())
        } else {
            server.clone()
        };
        let initial = self.settings.summary_ui.saved.is_none();
        self.settings.summary_ui.saved = Some(server);
        self.settings.auto_summaries = merged;
        if initial || !self.settings.summary_model.focused {
            self.settings.summary_model = TextEdit::new(
                self.settings
                    .auto_summaries
                    .models
                    .of(self.settings.auto_summaries.provider),
            );
        }
        self.settings.summary_providers = read.providers;
        self.settings.summary_last_error = read.last_error;
        self.settings.auto_summaries_loaded = true;
    }

    /// Handles summary reads, saves and connection tests. Returns true when `kind` belongs to
    /// auto-summaries settings.
    pub(super) fn settings_summary_on_reply(
        &mut self,
        kind: &str,
        fenced: bool,
        ok: bool,
        result: Option<&Value>,
        error: Option<&str>,
    ) -> bool {
        if kind == "auto_summaries" {
            if ok {
                match result.and_then(|value| {
                    serde_json::from_value::<super::AutoSummariesRead>(value.clone()).ok()
                }) {
                    Some(read) => self.settings_apply_summary_read(read),
                    None => {
                        self.settings.auto_summaries_loaded = false;
                        self.settings.loaded = false;
                        self.settings.error = Some("Invalid auto-summary settings".into());
                    }
                }
            } else {
                self.settings.auto_summaries_loaded = false;
                self.settings.loaded = false;
                self.settings.error = Some(
                    error
                        .filter(|message| !message.is_empty())
                        .unwrap_or("Settings request failed")
                        .to_owned(),
                );
            }
            return true;
        }
        if let Some(revision) = kind.strip_prefix("auto_summaries_save:") {
            let ui = &self.settings.summary_ui;
            if !fenced
                || !ui.saving
                || revision.parse::<u64>().ok() != Some(ui.save_revision)
                || !ui
                    .sent_pin
                    .as_ref()
                    .is_some_and(|pin| self.settings.host.holds(pin))
            {
                return true;
            }
            self.settings.summary_ui.saving = false;
            self.settings.summary_ui.sent_pin = None;
            let sent = self.settings.summary_ui.sent.take();
            if !ok {
                if let Some(saved) = self.settings.summary_ui.saved.clone() {
                    self.settings.auto_summaries = saved;
                    if !self.settings.summary_model.focused {
                        self.settings.summary_model = TextEdit::new(
                            self.settings
                                .auto_summaries
                                .models
                                .of(self.settings.auto_summaries.provider),
                        );
                    }
                }
                self.settings.error = Some(
                    error
                        .filter(|message| !message.is_empty())
                        .unwrap_or("Settings request failed")
                        .to_owned(),
                );
                return true;
            }
            let Some(response) = result.and_then(|value| {
                serde_json::from_value::<AutoSummarySettings>(value.clone()).ok()
            }) else {
                self.settings.error = Some("Invalid auto-summary settings".into());
                return true;
            };
            let current = self.settings.auto_summaries.clone();
            let next_local = match sent {
                Some(sent) => {
                    let delta = auto_summary_patch(&sent, &current);
                    apply_summary_patch(response.clone(), &delta).unwrap_or_else(|| current.clone())
                }
                None => response.clone(),
            };
            self.settings.summary_ui.saved = Some(response);
            self.settings.auto_summaries = next_local;
            self.settings.auto_summaries_loaded = true;
            if !self.settings.summary_model.focused {
                self.settings.summary_model = TextEdit::new(
                    self.settings
                        .auto_summaries
                        .models
                        .of(self.settings.auto_summaries.provider),
                );
            }
            if self.tab == Tab::Settings {
                self.shell.feedback = Some((crate::state::shell::Feedback::Saved, None));
            }
            // Edits made while the request was in flight go out as the next patch.
            self.settings_flush_summary_save();
            return true;
        }
        if let Some(token) = kind.strip_prefix("auto_summaries_test:") {
            if !fenced || self.settings.summary_ui.test_token.as_deref() != Some(token) {
                return true;
            }
            self.settings.summary_ui.test_token = None;
            self.settings.summary_ui.test_pin = None;
            self.settings.summary_ui.test_running = false;
            if ok {
                self.settings.summary_ui.test_passed = true;
                self.settings.summary_ui.test_error = None;
            } else {
                self.settings.summary_ui.test_passed = false;
                self.settings.summary_ui.test_error = Some(
                    error
                        .filter(|message| !message.is_empty())
                        .unwrap_or("Summariser test failed.")
                        .to_owned(),
                );
            }
            return true;
        }
        false
    }

    /// A reconnect or sign-in change drops pending saves and tests so nothing typed before it
    /// replays, and the next read starts from the server's settings.
    pub(super) fn settings_summary_reset_pending(&mut self) {
        let st = &mut self.settings;
        st.summary_ui.saving = false;
        st.summary_ui.sent = None;
        st.summary_ui.sent_pin = None;
        st.summary_ui.test_running = false;
        st.summary_ui.test_token = None;
        st.summary_ui.test_pin = None;
        st.summary_ui.test_passed = false;
        st.summary_ui.test_error = None;
        if let Some(saved) = st.summary_ui.saved.take() {
            st.auto_summaries = saved;
            st.summary_model =
                TextEdit::new(st.auto_summaries.models.of(st.auto_summaries.provider));
        }
        st.summary_ui.model_combo.close();
        st.summary_ui.reasoning_combo.close();
        st.summary_model.focused = false;
    }

    /// Switching host or disconnecting drops the host's summary settings, availability,
    /// connection test and pending save.
    pub(super) fn settings_summary_drop_host(&mut self) {
        self.settings_summary_reset_pending();
        let st = &mut self.settings;
        st.auto_summaries = AutoSummarySettings::default();
        st.auto_summaries_loaded = false;
        st.summary_providers.clear();
        st.summary_last_error = None;
        st.summary_model = TextEdit::new("");
    }
}
