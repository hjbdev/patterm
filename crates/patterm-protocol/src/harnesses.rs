//! The agent CLIs Patterm drives: which are installed, the owner's model
//! presets for each, and the models each offers.
//!
//! Shapes and meanings are the TypeScript server's (`HarnessProvider`,
//! `HarnessPresets`, `ModelCatalog`), and the settings keep its keys, so
//! imported settings read unchanged.

use std::collections::HashSet;
use std::fmt;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// An agent CLI Patterm can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(description = "")
)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "harnesses.ts")]
pub enum HarnessId {
    Claude,
    Codex,
    #[serde(rename = "opencode")]
    OpenCode,
    Agy,
}

impl HarnessId {
    /// Every harness, in the order the TypeScript server listed them.
    pub const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::OpenCode, Self::Agy];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Agy => "agy",
        }
    }

    /// The product's name, as shown to people.
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Agy => "Antigravity",
        }
    }

    /// For tight spaces and phrases such as "a new Claude agent".
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            _ => self.label(),
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|id| id.as_str() == value)
    }

    /// Only Codex presets choose a service tier.
    pub fn supports_service_tier(self) -> bool {
        self == Self::Codex
    }
}

impl fmt::Display for HarnessId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whether discovery found a harness and it ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "harnesses.ts")]
pub enum HarnessStatus {
    Available,
    Missing,
    /// On PATH, but it wouldn't run or answer.
    Broken,
}

impl HarnessStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Missing => "missing",
            Self::Broken => "broken",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Available, Self::Missing, Self::Broken]
            .into_iter()
            .find(|status| status.as_str() == value)
    }
}

/// One harness as the last discovery recorded it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "harnesses.ts")]
pub struct HarnessInstallation {
    pub id: String,
    pub harness: HarnessId,
    /// Empty when discovery didn't find it.
    pub executable_path: String,
    pub version: Option<String>,
    pub status: HarnessStatus,
    pub discovered_at: String,
    pub last_checked_at: String,
    /// What Patterm's adapter for it supports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub capabilities: Option<AgentCapabilities>,
}

/// How Patterm reaches a harness's agents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "harnesses.ts")]
pub enum AgentHostKind {
    /// A `patterm-host` process per generation.
    SupervisedSocket,
    /// The harness's own shared daemon (OpenCode).
    ExternalDaemon,
}

/// What the client may offer for a harness's agents: the client's view of
/// each adapter's capabilities (`AgentCapabilitiesDto`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "harnesses.ts")]
pub struct AgentCapabilities {
    pub host_kind: AgentHostKind,
    pub input: InputCapabilities,
    pub interactions: InteractionCapabilities,
    pub features: FeatureCapabilities,
    pub selectors: Selectors,
    /// The prefix of the harness's own message IDs, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message_id_prefix: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "harnesses.ts")]
pub struct InputCapabilities {
    pub steering: bool,
    pub native_queue: bool,
    pub configure_while_busy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "harnesses.ts")]
pub struct InteractionCapabilities {
    pub permissions: bool,
    pub questions: bool,
    pub forms: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "harnesses.ts")]
pub struct FeatureCapabilities {
    pub goals: bool,
    pub compact: bool,
    pub slash_commands: bool,
    pub voice: bool,
    pub stateless_generate: bool,
    pub service_tier: bool,
    pub older_messages: bool,
    pub task_output: bool,
}

/// The native names of the reasoning and speed controls.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "harnesses.ts")]
pub struct Selectors {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub speed: Option<String>,
}

impl AgentCapabilities {
    /// Each adapter's capabilities as the TypeScript server's declared them.
    pub fn of(harness: HarnessId) -> Self {
        let selector = |name: &str| Some(name.to_owned());
        match harness {
            HarnessId::Claude => Self {
                host_kind: AgentHostKind::SupervisedSocket,
                input: InputCapabilities {
                    steering: false,
                    native_queue: true,
                    configure_while_busy: true,
                },
                interactions: InteractionCapabilities {
                    permissions: true,
                    questions: true,
                    forms: true,
                },
                features: FeatureCapabilities {
                    goals: true,
                    compact: true,
                    slash_commands: true,
                    voice: false,
                    stateless_generate: false,
                    service_tier: false,
                    older_messages: false,
                    task_output: true,
                },
                selectors: Selectors {
                    reasoning: selector("effort"),
                    speed: None,
                },
                message_id_prefix: None,
            },
            HarnessId::Codex => Self {
                host_kind: AgentHostKind::SupervisedSocket,
                input: InputCapabilities {
                    steering: true,
                    native_queue: false,
                    configure_while_busy: true,
                },
                interactions: InteractionCapabilities {
                    permissions: true,
                    questions: true,
                    forms: true,
                },
                features: FeatureCapabilities {
                    goals: true,
                    compact: true,
                    slash_commands: true,
                    voice: true,
                    stateless_generate: false,
                    service_tier: true,
                    older_messages: true,
                    task_output: true,
                },
                selectors: Selectors {
                    reasoning: selector("effort"),
                    speed: selector("speed"),
                },
                message_id_prefix: None,
            },
            HarnessId::OpenCode => Self {
                host_kind: AgentHostKind::ExternalDaemon,
                input: InputCapabilities {
                    steering: true,
                    native_queue: true,
                    configure_while_busy: true,
                },
                interactions: InteractionCapabilities {
                    permissions: true,
                    questions: false,
                    forms: true,
                },
                features: FeatureCapabilities {
                    goals: true,
                    compact: true,
                    slash_commands: true,
                    voice: false,
                    stateless_generate: true,
                    service_tier: false,
                    older_messages: true,
                    task_output: true,
                },
                selectors: Selectors {
                    reasoning: selector("variant"),
                    speed: None,
                },
                message_id_prefix: Some("msg_".to_owned()),
            },
            HarnessId::Agy => Self {
                host_kind: AgentHostKind::SupervisedSocket,
                input: InputCapabilities {
                    steering: true,
                    native_queue: false,
                    configure_while_busy: false,
                },
                interactions: InteractionCapabilities {
                    permissions: true,
                    questions: false,
                    forms: true,
                },
                features: FeatureCapabilities {
                    goals: false,
                    compact: true,
                    slash_commands: true,
                    voice: false,
                    stateless_generate: false,
                    service_tier: false,
                    older_messages: true,
                    task_output: true,
                },
                selectors: Selectors {
                    reasoning: selector("thought_level"),
                    speed: None,
                },
                message_id_prefix: None,
            },
        }
    }
}

/// `harness_list` and `GET /api/harnesses`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "harnesses.ts")]
pub struct HarnessList {
    pub harnesses: Vec<HarnessInstallation>,
}

/// One harness as a scan found it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "harnesses.ts")]
pub struct DiscoveredHarness {
    pub harness: HarnessId,
    pub executable_path: Option<String>,
    pub version: Option<String>,
    pub status: HarnessStatus,
}

/// `harness_discover` and `POST /api/harnesses/discover`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "harnesses.ts")]
pub struct Discovery {
    pub harnesses: Vec<DiscoveredHarness>,
    /// Whether any harness's status, version or path changed.
    pub changed: bool,
}

/// What a harness's own sign-in check said. Account details it printed are
/// never kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "harnesses.ts")]
pub enum HarnessSignIn {
    SignedIn,
    SignedOut,
    Unknown,
}

// ---------------------------------------------------------------------------
// Profile faces

macro_rules! face_part {
    ($(#[$meta:meta])* $name:ident { $($variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
        #[serde(rename_all = "lowercase")]
        #[ts(export_to = "harnesses.ts")]
        pub enum $name { $($variant),+ }
    };
}

face_part!(
    /// A face's colour: a hue, white or graphite.
    FaceColor {
        Red,
        Orange,
        Amber,
        Yellow,
        Lime,
        Green,
        Teal,
        Cyan,
        Sky,
        Blue,
        Indigo,
        Violet,
        Purple,
        Pink,
        White,
        Graphite,
    }
);
face_part!(FaceShape {
    Circle,
    Squircle,
    Egg,
    Pill,
    Tall,
    Ghost,
    Blob,
    Hex,
    Drop
});
face_part!(FaceFinish {
    Soft,
    Flat,
    Glossy,
    Glow
});
face_part!(FaceMarking {
    None,
    Freckles,
    Spot,
    Stripe,
    Split,
    Belly
});
face_part!(FaceEyes {
    Dots,
    Wide,
    Sparkle,
    Happy,
    Line,
    Sleepy,
    Wink,
    Angry,
    Glasses,
    Shades,
    Visor,
    Cyclops,
});
face_part!(FaceMouth {
    None,
    Smile,
    Grin,
    Open,
    Flat,
    Cat,
    Tongue,
    Fangs
});
face_part!(FaceHat {
    None,
    Antenna,
    Ears,
    Bunny,
    Horns,
    Sprout,
    Tuft,
    Cap,
    Beanie,
    Crown,
    Halo,
    Party,
    Phones,
});
face_part!(FaceIdle {
    Still,
    Blink,
    Glance,
    Bob
});

/// The little character that stands for a preset in the launch menu. Every
/// part names one the client knows how to draw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "harnesses.ts")]
pub struct ProfileLook {
    pub color: FaceColor,
    pub shape: FaceShape,
    pub finish: FaceFinish,
    pub marking: FaceMarking,
    pub eyes: FaceEyes,
    pub mouth: FaceMouth,
    pub cheeks: bool,
    pub hat: FaceHat,
    pub accent: FaceColor,
    pub idle: FaceIdle,
}

// ---------------------------------------------------------------------------
// Presets

/// A named model choice for one harness. Null fields keep the CLI's own
/// configuration, so "no override" is a preset too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "harnesses.ts")]
pub struct HarnessPreset {
    pub id: String,
    pub harness: HarnessId,
    pub name: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    /// A Codex service tier ID, such as `priority` for Fast.
    pub service_tier: Option<String>,
    /// The face the launch menu shows; null draws one picked from the ID.
    pub look: Option<ProfileLook>,
}

/// Each harness's default preset ID, if it has one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "harnesses.ts")]
pub struct DefaultPresetIds {
    pub claude: Option<String>,
    pub codex: Option<String>,
    pub opencode: Option<String>,
    pub agy: Option<String>,
}

impl DefaultPresetIds {
    pub fn get(&self, harness: HarnessId) -> Option<&str> {
        match harness {
            HarnessId::Claude => &self.claude,
            HarnessId::Codex => &self.codex,
            HarnessId::OpenCode => &self.opencode,
            HarnessId::Agy => &self.agy,
        }
        .as_deref()
    }

    pub fn set(&mut self, harness: HarnessId, id: Option<String>) {
        let slot = match harness {
            HarnessId::Claude => &mut self.claude,
            HarnessId::Codex => &mut self.codex,
            HarnessId::OpenCode => &mut self.opencode,
            HarnessId::Agy => &mut self.agy,
        };
        *slot = id;
    }
}

/// The owner's presets (`harness.presets.v1`). Reading one checks it the
/// way the TypeScript schema did: strings trimmed and bounded, IDs unique,
/// names unique per harness, reasoning only with a model, a service tier
/// only for Codex, and each default naming one of its harness's presets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "harnesses.ts")]
pub struct HarnessPresetSettings {
    pub presets: Vec<HarnessPreset>,
    pub default_preset_id_by_harness: DefaultPresetIds,
}

impl HarnessPresetSettings {
    /// What a fresh install starts with: one "Default" preset per harness
    /// that passes no flags, so each CLI keeps its own configuration.
    pub fn seeded() -> Self {
        let mut defaults = DefaultPresetIds::default();
        let presets = HarnessId::ALL
            .into_iter()
            .map(|harness| {
                let id = format!("preset_default_{harness}");
                defaults.set(harness, Some(id.clone()));
                HarnessPreset {
                    id,
                    harness,
                    name: "Default".to_owned(),
                    model: None,
                    reasoning: None,
                    service_tier: None,
                    look: None,
                }
            })
            .collect();
        Self {
            presets,
            default_preset_id_by_harness: defaults,
        }
    }

    /// Checks the whole document; the first problem, named by its path.
    pub fn validate(&self) -> Result<(), String> {
        if self.presets.len() > MAX_PRESETS {
            return Err(format!("presets: at most {MAX_PRESETS} presets"));
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for (index, preset) in self.presets.iter().enumerate() {
            let at = |field: &str| format!("presets.{index}.{field}");
            check_text(&preset.id, 1, 80).map_err(|problem| format!("{}: {problem}", at("id")))?;
            check_text(&preset.name, 1, 60)
                .map_err(|problem| format!("{}: {problem}", at("name")))?;
            for (field, value, max) in [
                ("model", &preset.model, 160),
                ("reasoning", &preset.reasoning, 60),
                ("serviceTier", &preset.service_tier, 60),
            ] {
                if let Some(value) = value {
                    check_text(value, 1, max)
                        .map_err(|problem| format!("{}: {problem}", at(field)))?;
                }
            }
            if !ids.insert(preset.id.as_str()) {
                return Err(format!("{}: duplicate preset id: {}", at("id"), preset.id));
            }
            if !names.insert((preset.harness, preset.name.to_lowercase())) {
                return Err(format!(
                    "{}: duplicate preset name for {}: {}",
                    at("name"),
                    preset.harness,
                    preset.name
                ));
            }
            if preset.model.is_none() && preset.reasoning.is_some() {
                return Err(format!("{}: reasoning requires a model", at("reasoning")));
            }
            if !preset.harness.supports_service_tier() && preset.service_tier.is_some() {
                return Err(format!(
                    "{}: only Codex presets select a service tier",
                    at("serviceTier")
                ));
            }
        }
        for harness in HarnessId::ALL {
            let Some(id) = self.default_preset_id_by_harness.get(harness) else {
                continue;
            };
            if !self
                .presets
                .iter()
                .any(|preset| preset.id == id && preset.harness == harness)
            {
                return Err(format!(
                    "defaultPresetIdByHarness.{harness}: default preset for {harness} does not exist"
                ));
            }
        }
        Ok(())
    }
}

const MAX_PRESETS: usize = 100;

/// Trimmed text of `min..=max` UTF-16 units, as zod measured it.
fn check_text(value: &str, min: usize, max: usize) -> Result<(), String> {
    let length = value.encode_utf16().count();
    if value.trim() != value || !(min..=max).contains(&length) {
        return Err(format!(
            "expected trimmed text of {min} to {max} characters"
        ));
    }
    Ok(())
}

/// A string trimmed as zod's `.trim()` did, before its length is checked.
fn trimmed(value: String) -> String {
    let trimmed = value.trim();
    if trimmed.len() == value.len() {
        value
    } else {
        trimmed.to_owned()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPresetSettings {
    #[serde(default)]
    presets: Vec<RawPreset>,
    #[serde(default)]
    default_preset_id_by_harness: DefaultPresetIds,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPreset {
    id: String,
    harness: HarnessId,
    name: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    service_tier: Option<String>,
    /// A look this version can't read falls back to none instead of
    /// failing the whole list.
    #[serde(default, deserialize_with = "lenient_look")]
    look: Option<ProfileLook>,
}

fn lenient_look<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ProfileLook>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

impl<'de> Deserialize<'de> for HarnessPresetSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawPresetSettings::deserialize(deserializer)?;
        let settings = Self {
            presets: raw
                .presets
                .into_iter()
                .map(|preset| HarnessPreset {
                    id: trimmed(preset.id),
                    harness: preset.harness,
                    name: trimmed(preset.name),
                    model: preset.model.map(trimmed),
                    reasoning: preset.reasoning.map(trimmed),
                    service_tier: preset.service_tier.map(trimmed),
                    look: preset.look,
                })
                .collect(),
            default_preset_id_by_harness: raw.default_preset_id_by_harness,
        };
        settings.validate().map_err(D::Error::custom)?;
        Ok(settings)
    }
}

// ---------------------------------------------------------------------------
// Model catalogue

/// Where a harness's models came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "harnesses.ts")]
pub enum CatalogSource {
    /// Claude Code's aliases, when its CLI isn't installed.
    Builtin,
    Cli,
    Api,
}

/// A Codex service tier beyond Standard, such as `priority` labelled Fast.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "harnesses.ts")]
pub struct ServiceTier {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "harnesses.ts")]
pub struct HarnessModel {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub reasoning: Vec<String>,
    #[serde(default)]
    pub default_reasoning: Option<String>,
    /// The provider that serves the model, such as OpenCode's "Zen".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub service_tiers: Option<Vec<ServiceTier>>,
}

/// One harness's cached models. A failed refresh keeps the previous list
/// and records the error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "harnesses.ts")]
pub struct HarnessProviderCatalog {
    pub harness: HarnessId,
    pub source: CatalogSource,
    #[serde(default)]
    pub refreshed_at: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub models: Vec<HarnessModel>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "harnesses.ts")]
pub struct CatalogProviders {
    pub claude: Option<HarnessProviderCatalog>,
    pub codex: Option<HarnessProviderCatalog>,
    pub opencode: Option<HarnessProviderCatalog>,
    pub agy: Option<HarnessProviderCatalog>,
}

impl CatalogProviders {
    pub fn get(&self, harness: HarnessId) -> Option<&HarnessProviderCatalog> {
        match harness {
            HarnessId::Claude => &self.claude,
            HarnessId::Codex => &self.codex,
            HarnessId::OpenCode => &self.opencode,
            HarnessId::Agy => &self.agy,
        }
        .as_ref()
    }

    pub fn set(&mut self, harness: HarnessId, catalog: Option<HarnessProviderCatalog>) {
        let slot = match harness {
            HarnessId::Claude => &mut self.claude,
            HarnessId::Codex => &mut self.codex,
            HarnessId::OpenCode => &mut self.opencode,
            HarnessId::Agy => &mut self.agy,
        };
        *slot = catalog;
    }
}

/// OpenCode's shared server, restarted with the installed CLI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "harnesses.ts")]
pub struct OpenCodeServiceRestarted {
    /// The version the server runs now, which matches the CLI's.
    pub version: String,
}

/// Every harness's cached models (`harness.models.v1`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "harnesses.ts")]
pub struct HarnessModelCatalog {
    pub providers: CatalogProviders,
}

// ---------------------------------------------------------------------------
// Transcript images

/// A stored transcript image: its type and base64 bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "harnesses.ts")]
pub struct TranscriptImage {
    pub mime: String,
    pub data: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn presets_read_trimmed_and_checked() {
        let settings: HarnessPresetSettings = serde_json::from_value(json!({
            "presets": [{ "id": " p1 ", "harness": "codex", "name": " Fast ", "model": "gpt", "serviceTier": "priority", "look": { "color": "nope" } }],
            "defaultPresetIdByHarness": { "codex": "p1" }
        }))
        .expect("valid presets");
        assert_eq!(settings.presets[0].id, "p1");
        assert_eq!(settings.presets[0].name, "Fast");
        assert_eq!(settings.presets[0].look, None);
        assert_eq!(settings.default_preset_id_by_harness.claude, None);

        for (value, problem) in [
            (
                json!({ "presets": [{ "id": "a", "harness": "claude", "name": "x", "reasoning": "high" }] }),
                "reasoning requires a model",
            ),
            (
                json!({ "presets": [{ "id": "a", "harness": "claude", "name": "x", "model": "m", "serviceTier": "priority" }] }),
                "only Codex presets select a service tier",
            ),
            (
                json!({ "presets": [{ "id": "a", "harness": "claude", "name": "X" }, { "id": "b", "harness": "claude", "name": "x" }] }),
                "duplicate preset name for claude: x",
            ),
            (
                json!({ "presets": [], "defaultPresetIdByHarness": { "agy": "missing" } }),
                "default preset for agy does not exist",
            ),
            (
                json!({ "presets": [{ "id": "a", "harness": "claude", "name": "  " }] }),
                "presets.0.name",
            ),
        ] {
            let error = serde_json::from_value::<HarnessPresetSettings>(value)
                .expect_err(problem)
                .to_string();
            assert!(error.contains(problem), "{error}");
        }
    }

    #[test]
    fn the_seed_passes_its_own_checks() {
        let seeded = HarnessPresetSettings::seeded();
        assert_eq!(seeded.validate(), Ok(()));
        assert_eq!(
            seeded.default_preset_id_by_harness.opencode.as_deref(),
            Some("preset_default_opencode")
        );
    }
}
