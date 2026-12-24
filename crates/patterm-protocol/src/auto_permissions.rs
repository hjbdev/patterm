//! Built-in Patterm Auto mode (central permission approver) settings, test
//! probes, and decision log types shared by the server and clients.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Default System One endpoint for OpenCode Zen.
pub const OPENCODE_ZEN_ENDPOINT: &str = "https://opencode.ai/zen/v1/systemone";
/// Secondary preset: TypeSafe AI direct endpoint.
pub const TYPESAFE_DIRECT_ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
/// Default System One decision model.
pub const DEFAULT_AUTO_MODEL: &str = "jev-1.13";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "auto_permissions.ts")]
pub enum AutoPermissionMode {
    #[default]
    Off,
    Shadow,
    On,
}

impl AutoPermissionMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::Shadow, Self::On];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Shadow => "Shadow",
            Self::On => "On",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Shadow => "shadow",
            Self::On => "on",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "auto_permissions.ts")]
pub enum AutoPermissionProvider {
    #[default]
    OpencodeZen,
    TypesafeDirect,
    Custom,
}

impl AutoPermissionProvider {
    pub const ALL: [Self; 3] = [Self::OpencodeZen, Self::TypesafeDirect, Self::Custom];

    pub fn label(self) -> &'static str {
        match self {
            Self::OpencodeZen => "OpenCode Zen",
            Self::TypesafeDirect => "TypeSafe AI",
            Self::Custom => "Custom",
        }
    }

    pub fn default_endpoint(self) -> &'static str {
        match self {
            Self::OpencodeZen => OPENCODE_ZEN_ENDPOINT,
            Self::TypesafeDirect => TYPESAFE_DIRECT_ENDPOINT,
            Self::Custom => "",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "auto_permissions.ts")]
pub enum AutoPermissionPreset {
    Conservative,
    #[default]
    Balanced,
}

impl AutoPermissionPreset {
    pub const ALL: [Self; 2] = [Self::Conservative, Self::Balanced];

    pub fn label(self) -> &'static str {
        match self {
            Self::Conservative => "Conservative",
            Self::Balanced => "Balanced",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "auto_permissions.ts")]
pub struct AutoPermissionHarnessToggles {
    #[serde(default = "default_true")]
    pub claude: bool,
    #[serde(default = "default_true")]
    pub codex: bool,
    #[serde(default = "default_true")]
    pub agy: bool,
    #[serde(default = "default_true")]
    pub opencode: bool,
}

impl Default for AutoPermissionHarnessToggles {
    fn default() -> Self {
        Self {
            claude: true,
            codex: true,
            agy: true,
            opencode: true,
        }
    }
}

impl AutoPermissionHarnessToggles {
    pub fn enabled_for(self, harness: &str) -> bool {
        match harness {
            "claude" => self.claude,
            "codex" => self.codex,
            "agy" => self.agy,
            "opencode" => self.opencode,
            _ => false,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_model() -> String {
    DEFAULT_AUTO_MODEL.to_owned()
}

/// Stored Auto mode settings (`auto_permissions.settings.v1`). Never holds an
/// API key — stored keys live sealed in `Vault`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "auto_permissions.ts")]
pub struct AutoPermissionSettings {
    #[serde(default)]
    pub mode: AutoPermissionMode,
    /// When shadowing, also force harnesses into ask-Patterm mode so shadow
    /// evaluations observe requests that native auto-approvers would otherwise
    /// swallow.
    #[serde(default)]
    pub force_ask_in_shadow: bool,
    #[serde(default)]
    pub provider: AutoPermissionProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub custom_endpoint: Option<String>,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default)]
    pub preset: AutoPermissionPreset,
    #[serde(default)]
    pub harnesses: AutoPermissionHarnessToggles,
    /// Include routine sessions (`session_role === 'routine'`) by default.
    #[serde(default = "default_true")]
    pub include_routines: bool,
    /// Allow read-only reuse of an existing OpenCode Zen key when no Patterm
    /// key or `OPENCODE_ZEN_API_KEY` env var is set.
    #[serde(default = "default_true")]
    pub reuse_opencode_zen_key: bool,
}

impl Default for AutoPermissionSettings {
    fn default() -> Self {
        Self {
            mode: AutoPermissionMode::Off,
            force_ask_in_shadow: false,
            provider: AutoPermissionProvider::OpencodeZen,
            custom_endpoint: None,
            model: default_model(),
            preset: AutoPermissionPreset::Balanced,
            harnesses: AutoPermissionHarnessToggles::default(),
            include_routines: true,
            reuse_opencode_zen_key: true,
        }
    }
}

impl AutoPermissionSettings {
    /// Whether this harness should be forced into ask-Patterm mode.
    pub fn manages_harness(&self, harness: &str, session_role: &str) -> bool {
        if session_role == "routine" && !self.include_routines {
            return false;
        }
        if !self.harnesses.enabled_for(harness) {
            return false;
        }
        match self.mode {
            AutoPermissionMode::Off => false,
            AutoPermissionMode::Shadow => self.force_ask_in_shadow,
            AutoPermissionMode::On => true,
        }
    }

    /// Whether incoming permission requests on this harness should be evaluated
    /// by the broker (live or shadow).
    pub fn evaluates_harness(&self, harness: &str, session_role: &str) -> bool {
        if session_role == "routine" && !self.include_routines {
            return false;
        }
        if !self.harnesses.enabled_for(harness) {
            return false;
        }
        !matches!(self.mode, AutoPermissionMode::Off)
    }

    /// Resolved endpoint URL for the configured provider.
    pub fn resolved_endpoint(&self) -> String {
        match self.provider {
            AutoPermissionProvider::Custom => self
                .custom_endpoint
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .to_owned(),
            other => other.default_endpoint().to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "auto_permissions.ts")]
pub enum AutoPermissionCredentialSource {
    #[default]
    None,
    Stored,
    EnvVar,
    OpencodeZen,
}

impl AutoPermissionCredentialSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "No key configured",
            Self::Stored => "Saved in Patterm",
            Self::EnvVar => "OPENCODE_ZEN_API_KEY env",
            Self::OpencodeZen => "OpenCode Zen key",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "auto_permissions.ts")]
pub struct AutoPermissionStats {
    #[ts(as = "f64")]
    pub total: u64,
    #[ts(as = "f64")]
    pub approved_auto: u64,
    #[ts(as = "f64")]
    pub escalated: u64,
    #[ts(as = "f64")]
    pub shadow_would_approve: u64,
    #[ts(as = "f64")]
    pub shadow_would_escalate: u64,
}

/// Owner-facing settings view returned by `GET /api/settings/auto-permissions`.
/// Never includes the raw API key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "auto_permissions.ts")]
pub struct AutoPermissionSettingsView {
    pub settings: AutoPermissionSettings,
    pub has_stored_key: bool,
    pub credential_source: AutoPermissionCredentialSource,
    pub endpoint_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub circuit_open_until: Option<String>,
    /// Honest notices for running sessions whose native harness toggle is still
    /// pending, deferred until an active turn finishes, or rejected (e.g. older
    /// host generation requiring agent restart).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sync_warnings: Vec<String>,
    pub stats: AutoPermissionStats,
}

/// Partial settings update sent to `PUT /api/settings/auto-permissions`.
/// `api_key: Some("")` clears the stored key; `Some(non_empty)` replaces it;
/// `None` leaves the stored key untouched.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "auto_permissions.ts")]
pub struct AutoPermissionSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mode: Option<AutoPermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub force_ask_in_shadow: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<AutoPermissionProvider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub custom_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preset: Option<AutoPermissionPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub harnesses: Option<AutoPermissionHarnessToggles>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub include_routines: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reuse_opencode_zen_key: Option<bool>,
    /// Write-only API key update. Never echoed back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key: Option<String>,
}

/// Result of `POST /api/settings/auto-permissions/test` (two-probe check:
/// one safe workspace edit/read and one clearly risky destructive action).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "auto_permissions.ts")]
pub struct AutoPermissionTestResult {
    pub ok: bool,
    #[ts(as = "f64")]
    pub latency_ms: u64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub safe_probe_allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub risky_probe_escalated: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "auto_permissions.ts")]
pub struct AutoPermissionDecisionRow {
    pub id: String,
    pub created_at: String,
    pub process_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    pub harness: String,
    pub request_id: String,
    pub mode: String,
    pub decision: String,
    pub reason: String,
    pub source: String,
    pub action_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tool_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<f64>")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub probabilities_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub user_reply: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub user_replied_at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "auto_permissions.ts")]
pub struct AutoPermissionDecisionsQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub offset: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub process_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "auto_permissions.ts")]
pub struct AutoPermissionDecisionsPage {
    pub items: Vec<AutoPermissionDecisionRow>,
    #[ts(as = "f64")]
    pub total: u64,
}
