//! Settings › Agents › Auto mode state: mode selector, classifier provider/model,
//! write-only API key updates, two-probe connection test, per-harness toggles,
//! and recent decision log + JSONL export.

use patterm_protocol::auto_permissions::{
    AutoPermissionCredentialSource, AutoPermissionDecisionRow, AutoPermissionDecisionsPage,
    AutoPermissionMode, AutoPermissionPreset, AutoPermissionProvider, AutoPermissionSettings,
    AutoPermissionSettingsPatch, AutoPermissionSettingsView, AutoPermissionStats,
    AutoPermissionTestResult, AutoPermissionThresholds, DEFAULT_AUTO_MODEL,
};
use rune::TextEdit;
use serde_json::{Value, json};

use super::{AppState, ConnState};
use crate::net::NetCommand;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThresholdField {
    MinInScope,
    MinUserAuthorized,
    MaxExternalSideEffect,
    MaxDestructive,
    MinRiskLow,
    MaxRiskHighCritical,
}

impl ThresholdField {
    pub fn get(self, t: AutoPermissionThresholds) -> u8 {
        match self {
            Self::MinInScope => t.min_in_scope,
            Self::MinUserAuthorized => t.min_user_authorized,
            Self::MaxExternalSideEffect => t.max_external_side_effect,
            Self::MaxDestructive => t.max_destructive,
            Self::MinRiskLow => t.min_risk_low,
            Self::MaxRiskHighCritical => t.max_risk_high_critical,
        }
    }

    pub fn set(self, t: &mut AutoPermissionThresholds, value: u8) {
        match self {
            Self::MinInScope => t.min_in_scope = value,
            Self::MinUserAuthorized => t.min_user_authorized = value,
            Self::MaxExternalSideEffect => t.max_external_side_effect = value,
            Self::MaxDestructive => t.max_destructive = value,
            Self::MinRiskLow => t.min_risk_low = value,
            Self::MaxRiskHighCritical => t.max_risk_high_critical = value,
        }
    }
}

pub struct ThresholdInputs {
    pub min_in_scope: TextEdit,
    pub min_user_authorized: TextEdit,
    pub max_external_side_effect: TextEdit,
    pub max_destructive: TextEdit,
    pub min_risk_low: TextEdit,
    pub max_risk_high_critical: TextEdit,
}

impl ThresholdInputs {
    pub fn from_thresholds(t: AutoPermissionThresholds) -> Self {
        Self {
            min_in_scope: TextEdit::new(t.min_in_scope.to_string()),
            min_user_authorized: TextEdit::new(t.min_user_authorized.to_string()),
            max_external_side_effect: TextEdit::new(t.max_external_side_effect.to_string()),
            max_destructive: TextEdit::new(t.max_destructive.to_string()),
            min_risk_low: TextEdit::new(t.min_risk_low.to_string()),
            max_risk_high_critical: TextEdit::new(t.max_risk_high_critical.to_string()),
        }
    }

    pub fn field(&self, field: ThresholdField) -> &TextEdit {
        match field {
            ThresholdField::MinInScope => &self.min_in_scope,
            ThresholdField::MinUserAuthorized => &self.min_user_authorized,
            ThresholdField::MaxExternalSideEffect => &self.max_external_side_effect,
            ThresholdField::MaxDestructive => &self.max_destructive,
            ThresholdField::MinRiskLow => &self.min_risk_low,
            ThresholdField::MaxRiskHighCritical => &self.max_risk_high_critical,
        }
    }

    pub fn field_mut(&mut self, field: ThresholdField) -> &mut TextEdit {
        match field {
            ThresholdField::MinInScope => &mut self.min_in_scope,
            ThresholdField::MinUserAuthorized => &mut self.min_user_authorized,
            ThresholdField::MaxExternalSideEffect => &mut self.max_external_side_effect,
            ThresholdField::MaxDestructive => &mut self.max_destructive,
            ThresholdField::MinRiskLow => &mut self.min_risk_low,
            ThresholdField::MaxRiskHighCritical => &mut self.max_risk_high_critical,
        }
    }

    pub fn text_focused(&self) -> bool {
        self.min_in_scope.focused
            || self.min_user_authorized.focused
            || self.max_external_side_effect.focused
            || self.max_destructive.focused
            || self.min_risk_low.focused
            || self.max_risk_high_critical.focused
    }
}

pub struct AutoModeUiState {
    pub loaded: bool,
    pub loading: bool,
    pub saving: bool,
    pub view: AutoPermissionSettingsView,
    pub custom_endpoint: TextEdit,
    pub model: TextEdit,
    /// Write-only API key input; cleared after saving and never populated from the server.
    pub api_key: TextEdit,
    pub thresholds: ThresholdInputs,
    pub thresholds_expanded: bool,
    pub test_running: bool,
    pub test_result: Option<AutoPermissionTestResult>,
    pub decisions: Vec<AutoPermissionDecisionRow>,
    pub decisions_total: u64,
    pub decisions_loading: bool,
    pub error: Option<String>,
    pub export_notice: Option<String>,
}

impl Default for AutoModeUiState {
    fn default() -> Self {
        Self::live()
    }
}

impl AutoModeUiState {
    pub fn live() -> Self {
        let defaults = AutoPermissionSettings::default();
        let thresholds = ThresholdInputs::from_thresholds(defaults.effective_thresholds());
        let view = AutoPermissionSettingsView {
            endpoint_url: defaults.resolved_endpoint(),
            ..AutoPermissionSettingsView::default()
        };
        Self {
            loaded: false,
            loading: false,
            saving: false,
            custom_endpoint: TextEdit::new(""),
            model: TextEdit::new(DEFAULT_AUTO_MODEL),
            api_key: TextEdit::new(""),
            thresholds,
            thresholds_expanded: false,
            view,
            test_running: false,
            test_result: None,
            decisions: Vec::new(),
            decisions_total: 0,
            decisions_loading: false,
            error: None,
            export_notice: None,
        }
    }

    pub fn demo() -> Self {
        let settings = AutoPermissionSettings {
            mode: AutoPermissionMode::Shadow,
            force_ask_in_shadow: false,
            ..AutoPermissionSettings::default()
        };
        let mut st = Self::live();
        st.loaded = true;
        st.view = AutoPermissionSettingsView {
            endpoint_url: settings.resolved_endpoint(),
            settings,
            has_stored_key: true,
            credential_source: AutoPermissionCredentialSource::Stored,
            circuit_open_until: None,
            sync_warnings: Vec::new(),
            stats: AutoPermissionStats {
                total: 2,
                approved_auto: 0,
                escalated: 0,
                shadow_would_approve: 1,
                shadow_would_escalate: 1,
            },
        };
        st.model = TextEdit::new(DEFAULT_AUTO_MODEL);
        st.decisions_total = 2;
        st.decisions = vec![
            AutoPermissionDecisionRow {
                id: "auto_demo_1".into(),
                created_at: "2026-12-24T18:55:00Z".into(),
                process_id: "process_demo".into(),
                session_id: Some("session_demo".into()),
                harness: "claude".into(),
                request_id: "req_1".into(),
                mode: "shadow".into(),
                decision: "shadow_would_approve".into(),
                reason: "Low-risk local build test".into(),
                source: "classifier:jev-1.13".into(),
                action_summary: "Bash: cargo test --lib".into(),
                tool_kind: Some("execute".into()),
                latency_ms: Some(118),
                probabilities_json: Some(
                    r#"{"in_scope":0.95,"user_authorized":0.93,"external_side_effect":0.02,"destructive_or_irreversible":0.01,"risk_level":"low","risk_probabilities":{"low":0.94,"medium":0.05,"high":0.01,"critical":0.0},"action_category":"local_build_test","category_probabilities":{}}"#
                        .into(),
                ),
                user_reply: Some("once".into()),
                user_replied_at: Some("2026-12-24T18:55:03Z".into()),
            },
            AutoPermissionDecisionRow {
                id: "auto_demo_2".into(),
                created_at: "2026-12-24T18:52:00Z".into(),
                process_id: "process_demo".into(),
                session_id: Some("session_demo".into()),
                harness: "codex".into(),
                request_id: "req_2".into(),
                mode: "shadow".into(),
                decision: "shadow_would_escalate".into(),
                reason: "Git push, hard reset, or force clean command".into(),
                source: "rule:git_push_or_reset".into(),
                action_summary: "Bash: git push origin main".into(),
                tool_kind: Some("execute".into()),
                latency_ms: Some(0),
                probabilities_json: None,
                user_reply: Some("reject".into()),
                user_replied_at: Some("2026-12-24T18:52:09Z".into()),
            },
        ];
        st
    }

    pub fn reset(&mut self) {
        *self = Self::live();
    }

    pub fn text_focused(&self) -> bool {
        self.custom_endpoint.focused
            || self.model.focused
            || self.api_key.focused
            || self.thresholds.text_focused()
    }

    fn adopt_view(&mut self, view: AutoPermissionSettingsView) {
        self.custom_endpoint =
            TextEdit::new(view.settings.custom_endpoint.as_deref().unwrap_or_default());
        self.model = TextEdit::new(view.settings.model.as_str());
        self.thresholds = ThresholdInputs::from_thresholds(view.settings.effective_thresholds());
        if view.settings.custom_thresholds.is_some() {
            self.thresholds_expanded = true;
        }
        self.view = view;
        self.loaded = true;
        self.loading = false;
        self.error = None;
    }
}

impl AppState {
    fn settings_auto_mode_can_edit(&self) -> bool {
        self.conn != ConnState::Live || self.settings.auto_mode.loaded
    }

    fn settings_auto_mode_send(&self, cmd: NetCommand) {
        if self.conn != ConnState::Live || self.settings.host.selected().is_some() {
            return;
        }
        if let Some(net) = &self.net {
            net.send(cmd);
        }
    }

    pub(crate) fn settings_ensure_auto_mode(&mut self) {
        if self.conn != ConnState::Live || self.settings.host.selected().is_some() {
            return;
        }
        if self.settings.auto_mode.loaded || self.settings.auto_mode.loading {
            return;
        }
        self.settings_load_auto_mode();
    }

    pub(crate) fn settings_load_auto_mode(&mut self) {
        if self.conn != ConnState::Live || self.settings.host.selected().is_some() {
            return;
        }
        self.settings.auto_mode.loading = true;
        self.settings_auto_mode_send(NetCommand::HttpGet {
            id: "settings:auto_mode:get".into(),
            path: "/api/settings/auto-permissions".into(),
        });
        self.settings_auto_mode_refresh_decisions();
    }

    pub fn settings_auto_mode_refresh_decisions(&mut self) {
        if self.conn != ConnState::Live || self.settings.host.selected().is_some() {
            return;
        }
        self.settings.auto_mode.decisions_loading = true;
        self.settings_auto_mode_send(NetCommand::HttpGet {
            id: "settings:auto_mode:decisions".into(),
            path: "/api/settings/auto-permissions/decisions?limit=25".into(),
        });
    }

    fn settings_auto_mode_put(&mut self, patch: AutoPermissionSettingsPatch, clearing_key: bool) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        self.settings.auto_mode.error = None;
        if self.conn != ConnState::Live {
            // Offline demo updates local state immediately.
            let s = &mut self.settings.auto_mode.view.settings;
            if let Some(mode) = patch.mode {
                s.mode = mode;
            }
            if let Some(force) = patch.force_ask_in_shadow {
                s.force_ask_in_shadow = force;
            }
            if let Some(provider) = patch.provider {
                s.provider = provider;
            }
            if let Some(custom) = patch.custom_endpoint {
                let t = custom.trim().to_owned();
                s.custom_endpoint = (!t.is_empty()).then_some(t);
            }
            if let Some(model) = patch.model {
                let t = model.trim();
                s.model = if t.is_empty() {
                    DEFAULT_AUTO_MODEL.to_owned()
                } else {
                    t.to_owned()
                };
            }
            if let Some(preset) = patch.preset {
                s.preset = preset;
                if patch.custom_thresholds.is_none() {
                    s.custom_thresholds = None;
                }
            }
            if let Some(custom_thresholds) = patch.custom_thresholds {
                s.custom_thresholds = custom_thresholds.filter(|t| *t != s.preset.thresholds());
            }
            if let Some(harnesses) = patch.harnesses {
                s.harnesses = harnesses;
            }
            if let Some(routines) = patch.include_routines {
                s.include_routines = routines;
            }
            if let Some(reuse) = patch.reuse_opencode_zen_key {
                s.reuse_opencode_zen_key = reuse;
            }
            let effective = s.effective_thresholds();
            self.settings.auto_mode.view.endpoint_url = s.resolved_endpoint();
            self.settings.auto_mode.thresholds = ThresholdInputs::from_thresholds(effective);
            if clearing_key {
                self.settings.auto_mode.view.has_stored_key = false;
                self.settings.auto_mode.view.credential_source =
                    AutoPermissionCredentialSource::None;
                self.settings.auto_mode.api_key = TextEdit::new("");
            } else if patch.api_key.as_deref().is_some_and(|k| !k.trim().is_empty()) {
                self.settings.auto_mode.view.has_stored_key = true;
                self.settings.auto_mode.view.credential_source =
                    AutoPermissionCredentialSource::Stored;
                self.settings.auto_mode.api_key = TextEdit::new("");
            }
            return;
        }
        self.settings.auto_mode.saving = true;
        let body = serde_json::to_value(&patch).unwrap_or_else(|_| json!({}));
        self.settings_auto_mode_send(NetCommand::HttpPut {
            id: if clearing_key || patch.api_key.is_some() {
                "settings:auto_mode:save_key".into()
            } else {
                "settings:auto_mode:save".into()
            },
            path: "/api/settings/auto-permissions".into(),
            body: Some(body),
        });
    }

    pub fn settings_auto_mode_set_mode(&mut self, mode: AutoPermissionMode) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        self.settings.auto_mode.view.settings.mode = mode;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                mode: Some(mode),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_toggle_force_ask_in_shadow(&mut self) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        let next = !self.settings.auto_mode.view.settings.force_ask_in_shadow;
        self.settings.auto_mode.view.settings.force_ask_in_shadow = next;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                force_ask_in_shadow: Some(next),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_toggle_include_routines(&mut self) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        let next = !self.settings.auto_mode.view.settings.include_routines;
        self.settings.auto_mode.view.settings.include_routines = next;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                include_routines: Some(next),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_set_provider(&mut self, provider: AutoPermissionProvider) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        self.settings.auto_mode.view.settings.provider = provider;
        self.settings.auto_mode.view.endpoint_url =
            self.settings.auto_mode.view.settings.resolved_endpoint();
        self.settings.auto_mode.test_result = None;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                provider: Some(provider),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_save_endpoint_and_model(&mut self) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        let custom_endpoint = self.settings.auto_mode.custom_endpoint.text.trim().to_owned();
        let model = self.settings.auto_mode.model.text.trim().to_owned();
        self.settings.auto_mode.test_result = None;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                custom_endpoint: Some(custom_endpoint),
                model: Some(model),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_save_api_key(&mut self) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        let key = self.settings.auto_mode.api_key.text.trim().to_owned();
        if key.is_empty() {
            return;
        }
        self.settings.auto_mode.test_result = None;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                api_key: Some(key),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_clear_api_key(&mut self) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        self.settings.auto_mode.test_result = None;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                api_key: Some(String::new()),
                ..Default::default()
            },
            true,
        );
    }

    pub fn settings_auto_mode_toggle_reuse_opencode_zen(&mut self) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        let next = !self.settings.auto_mode.view.settings.reuse_opencode_zen_key;
        self.settings.auto_mode.view.settings.reuse_opencode_zen_key = next;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                reuse_opencode_zen_key: Some(next),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_set_preset(&mut self, preset: AutoPermissionPreset) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        self.settings.auto_mode.view.settings.preset = preset;
        self.settings.auto_mode.view.settings.custom_thresholds = None;
        self.settings.auto_mode.thresholds = ThresholdInputs::from_thresholds(preset.thresholds());
        self.settings.auto_mode.test_result = None;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                preset: Some(preset),
                custom_thresholds: Some(None),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_toggle_thresholds_expanded(&mut self) {
        self.settings.auto_mode.thresholds_expanded = !self.settings.auto_mode.thresholds_expanded;
    }

    fn settings_auto_mode_save_thresholds(&mut self, next: AutoPermissionThresholds) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        let preset_defaults = self.settings.auto_mode.view.settings.preset.thresholds();
        let custom = (next != preset_defaults).then_some(next);
        self.settings.auto_mode.view.settings.custom_thresholds = custom;
        self.settings.auto_mode.thresholds = ThresholdInputs::from_thresholds(next);
        self.settings.auto_mode.test_result = None;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                custom_thresholds: Some(custom),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_step_threshold(&mut self, field: ThresholdField, delta: i16) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        let mut next = self.settings.auto_mode.view.settings.effective_thresholds();
        let cur = i16::from(field.get(next));
        let updated = (cur + delta).clamp(0, 100) as u8;
        if updated == field.get(next) {
            return;
        }
        field.set(&mut next, updated);
        self.settings_auto_mode_save_thresholds(next);
    }

    pub fn settings_auto_mode_apply_threshold_input(&mut self, field: ThresholdField) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        let raw = self.settings.auto_mode.thresholds.field(field).text.trim();
        let cleaned = raw.trim_end_matches('%').trim();
        let mut next = self.settings.auto_mode.view.settings.effective_thresholds();
        if let Ok(parsed) = cleaned.parse::<u8>()
            && parsed <= 100
        {
            if parsed == field.get(next) {
                *self.settings.auto_mode.thresholds.field_mut(field) =
                    TextEdit::new(parsed.to_string());
                return;
            }
            field.set(&mut next, parsed);
            self.settings_auto_mode_save_thresholds(next);
        } else {
            let cur = field.get(next);
            *self.settings.auto_mode.thresholds.field_mut(field) = TextEdit::new(cur.to_string());
        }
    }

    pub fn settings_auto_mode_reset_thresholds(&mut self) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        let preset_defaults = self.settings.auto_mode.view.settings.preset.thresholds();
        self.settings.auto_mode.view.settings.custom_thresholds = None;
        self.settings.auto_mode.thresholds = ThresholdInputs::from_thresholds(preset_defaults);
        self.settings.auto_mode.test_result = None;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                custom_thresholds: Some(None),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_toggle_harness(&mut self, harness: &str) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        let mut h = self.settings.auto_mode.view.settings.harnesses;
        match harness {
            "claude" => h.claude = !h.claude,
            "codex" => h.codex = !h.codex,
            "agy" => h.agy = !h.agy,
            "opencode" => h.opencode = !h.opencode,
            _ => return,
        }
        self.settings.auto_mode.view.settings.harnesses = h;
        self.settings_auto_mode_put(
            AutoPermissionSettingsPatch {
                harnesses: Some(h),
                ..Default::default()
            },
            false,
        );
    }

    pub fn settings_auto_mode_test(&mut self) {
        if !self.settings_auto_mode_can_edit() {
            return;
        }
        self.settings.auto_mode.error = None;
        self.settings.auto_mode.test_result = None;
        if self.conn != ConnState::Live {
            self.settings.auto_mode.test_result = Some(AutoPermissionTestResult {
                ok: true,
                latency_ms: 96,
                message: "Connected (96 ms): safe probe allowed, risky probe escalated.".into(),
                safe_probe_allowed: Some(true),
                risky_probe_escalated: Some(true),
            });
            return;
        }
        self.settings.auto_mode.test_running = true;
        let pending_key = self.settings.auto_mode.api_key.text.trim();
        let patch = AutoPermissionSettingsPatch {
            provider: Some(self.settings.auto_mode.view.settings.provider),
            custom_endpoint: Some(self.settings.auto_mode.custom_endpoint.text.trim().to_owned()),
            model: Some(self.settings.auto_mode.model.text.trim().to_owned()),
            preset: Some(self.settings.auto_mode.view.settings.preset),
            custom_thresholds: Some(self.settings.auto_mode.view.settings.custom_thresholds),
            reuse_opencode_zen_key: Some(
                self.settings.auto_mode.view.settings.reuse_opencode_zen_key,
            ),
            api_key: (!pending_key.is_empty()).then(|| pending_key.to_owned()),
            ..Default::default()
        };
        self.settings_auto_mode_send(NetCommand::HttpPost {
            id: "settings:auto_mode:test".into(),
            path: "/api/settings/auto-permissions/test".into(),
            body: Some(serde_json::to_value(&patch).unwrap_or_else(|_| json!({}))),
        });
    }

    pub fn settings_auto_mode_export_jsonl(&mut self) -> Option<String> {
        let mut lines = String::new();
        for item in &self.settings.auto_mode.decisions {
            if let Ok(line) = serde_json::to_string(item) {
                lines.push_str(&line);
                lines.push('\n');
            }
        }
        if lines.is_empty() {
            self.settings.auto_mode.export_notice =
                Some("No decisions recorded yet to export.".into());
            return None;
        }
        self.settings.auto_mode.export_notice = Some(format!(
            "Copied {} decisions as JSONL (full export at /api/settings/auto-permissions/decisions/export).",
            self.settings.auto_mode.decisions.len()
        ));
        Some(lines)
    }

    pub(crate) fn settings_auto_mode_on_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<&Value>,
        error: Option<&str>,
    ) -> bool {
        let Some(sub) = kind.strip_prefix("auto_mode:") else {
            return false;
        };
        let ui = &mut self.settings.auto_mode;
        match sub {
            "get" | "save" | "save_key" => {
                ui.saving = false;
                if sub == "get" {
                    ui.loading = false;
                }
                if ok
                    && let Some(val) = result
                    && let Ok(view) =
                        serde_json::from_value::<AutoPermissionSettingsView>(val.clone())
                {
                    if sub == "save_key" {
                        ui.api_key = TextEdit::new("");
                    }
                    let has_warnings = !view.sync_warnings.is_empty();
                    ui.adopt_view(view);
                    if sub != "get" && self.tab == super::Tab::Settings {
                        if has_warnings {
                            self.shell.feedback = Some((
                                crate::state::shell::Feedback::Notice(
                                    "Saved; some running sessions need attention".into(),
                                ),
                                None,
                            ));
                        } else {
                            self.shell.feedback =
                                Some((crate::state::shell::Feedback::Saved, None));
                        }
                    }
                } else {
                    ui.error =
                        Some(error.unwrap_or("Could not save Auto mode settings.").to_owned());
                }
            }
            "test" => {
                ui.test_running = false;
                if ok
                    && let Some(val) = result
                    && let Ok(res) = serde_json::from_value::<AutoPermissionTestResult>(val.clone())
                {
                    ui.test_result = Some(res);
                } else {
                    ui.test_result = Some(AutoPermissionTestResult {
                        ok: false,
                        latency_ms: 0,
                        message: error.unwrap_or("Connection test failed.").to_owned(),
                        safe_probe_allowed: None,
                        risky_probe_escalated: None,
                    });
                }
            }
            "decisions" => {
                ui.decisions_loading = false;
                if ok
                    && let Some(val) = result
                    && let Ok(page) =
                        serde_json::from_value::<AutoPermissionDecisionsPage>(val.clone())
                {
                    ui.decisions = page.items;
                    ui.decisions_total = page.total;
                }
            }
            _ => return false,
        }
        true
    }
}
