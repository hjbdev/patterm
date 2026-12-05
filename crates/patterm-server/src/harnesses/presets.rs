//! The owner's model presets per harness (`harness.presets.v1`), and what a
//! launch resolves them to.
//!
//! IDs are made here; callers address presets by ID or case-insensitive
//! name. Every change checks the whole document again, so defaults and
//! names stay sound.

use axum::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::{
    DefaultPresetIds, HarnessId, HarnessPreset, HarnessPresetSettings,
};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::settings;

pub const KEY: &str = "harness.presets.v1";
/// Launch menus cache presets until settings change.
const CHANGES: &[ChangeTopic] = &[ChangeTopic::Settings];

/// Changes read, change and write the whole document; one at a time.
static WRITING: Mutex<()> = Mutex::const_new(());

/// The saved presets. A fresh install has one "Default" per harness; a
/// stored value that no longer reads has none. Presets for harnesses this
/// version doesn't know are dropped first, so one doesn't lose the rest.
pub async fn read(db: &Database) -> AppResult<HarnessPresetSettings> {
    Ok(parse(settings::read_raw(db, KEY).await?))
}

/// The presets in `KEY`'s stored text, as [`read`] reads them, for a
/// caller that read it in its own transaction.
pub fn parse(json: Option<String>) -> HarnessPresetSettings {
    let Some(json) = json else {
        return HarnessPresetSettings::seeded();
    };
    let parsed = serde_json::from_str::<Value>(&json).and_then(|mut saved| {
        if let Some(presets) = saved.get_mut("presets").and_then(Value::as_array_mut) {
            presets.retain(|preset| {
                preset
                    .get("harness")
                    .and_then(Value::as_str)
                    .and_then(HarnessId::parse)
                    .is_some()
            });
        }
        serde_json::from_value::<HarnessPresetSettings>(saved)
    });
    parsed.unwrap_or_else(|error| {
        tracing::warn!(key = KEY, %error, "the stored presets no longer read; using none");
        HarnessPresetSettings {
            presets: Vec::new(),
            default_preset_id_by_harness: DefaultPresetIds::default(),
        }
    })
}

/// Replaces every preset, as the settings page saves them.
pub async fn replace(
    app: &App,
    settings: HarnessPresetSettings,
) -> AppResult<HarnessPresetSettings> {
    let _writing = WRITING.lock().await;
    save(app, settings).await
}

async fn save(app: &App, settings: HarnessPresetSettings) -> AppResult<HarnessPresetSettings> {
    settings.validate().map_err(invalid)?;
    settings::write_raw(app, KEY, &serde_json::to_string(&settings)?, CHANGES).await?;
    Ok(settings)
}

fn invalid(message: String) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message)
}

/// The agent-facing view: each preset says whether it's its harness's
/// default. Faces are for people and stay out of it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Description {
    pub presets: Vec<DescribedPreset>,
    pub default_preset_id_by_harness: DefaultPresetIds,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DescribedPreset {
    pub id: String,
    pub harness: HarnessId,
    pub name: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
    pub default: bool,
}

pub fn describe(settings: HarnessPresetSettings) -> Description {
    let defaults = settings.default_preset_id_by_harness;
    Description {
        presets: settings
            .presets
            .into_iter()
            .map(|preset| DescribedPreset {
                default: defaults.get(preset.harness) == Some(preset.id.as_str()),
                id: preset.id,
                harness: preset.harness,
                name: preset.name,
                model: preset.model,
                reasoning: preset.reasoning,
                service_tier: preset.service_tier,
            })
            .collect(),
        default_preset_id_by_harness: defaults,
    }
}

/// A harness, as tools name one.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HarnessArg {
    Claude,
    Codex,
    #[serde(rename = "opencode")]
    OpenCode,
    Agy,
}

impl From<HarnessArg> for HarnessId {
    fn from(harness: HarnessArg) -> Self {
        match harness {
            HarnessArg::Claude => Self::Claude,
            HarnessArg::Codex => Self::Codex,
            HarnessArg::OpenCode => Self::OpenCode,
            HarnessArg::Agy => Self::Agy,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatePreset {
    pub harness: HarnessArg,
    pub name: String,
    /// Omit or pass null to keep the harness's own configured model.
    #[schemars(extend("x-nullable" = true))]
    pub model: Option<String>,
    #[schemars(extend("x-nullable" = true))]
    pub reasoning: Option<String>,
    #[schemars(extend("x-nullable" = true))]
    pub service_tier: Option<String>,
    #[serde(default)]
    pub default: bool,
}

/// A field that may be left out, set to null, or set: `None`, `Some(None)`
/// and `Some(Some(..))`.
type Change = Option<Option<String>>;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePreset {
    /// The preset's ID or name.
    #[serde(rename = "ref")]
    pub reference: String,
    pub harness: Option<HarnessArg>,
    pub name: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(extend("x-nullable" = true), with = "Option<String>")]
    pub model: Change,
    #[serde(default, deserialize_with = "present")]
    #[schemars(extend("x-nullable" = true), with = "Option<String>")]
    pub reasoning: Change,
    #[serde(default, deserialize_with = "present")]
    #[schemars(extend("x-nullable" = true), with = "Option<String>")]
    pub service_tier: Change,
    pub default: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RemovePreset {
    /// The preset's ID or name.
    #[serde(rename = "ref")]
    pub reference: String,
    pub harness: Option<HarnessArg>,
}

fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Change, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// Trimmed text of 1 to `max` characters, as zod's `.trim().min(1).max(..)`.
fn text(value: &str, field: &str, max: usize) -> AppResult<String> {
    let trimmed = value.trim();
    let length = trimmed.encode_utf16().count();
    if !(1..=max).contains(&length) {
        return Err(invalid(format!(
            "{field}: expected trimmed text of 1 to {max} characters"
        )));
    }
    Ok(trimmed.to_owned())
}

fn optional_text(value: Option<&str>, field: &str, max: usize) -> AppResult<Option<String>> {
    value.map(|value| text(value, field, max)).transpose()
}

pub async fn create(app: &App, input: CreatePreset) -> AppResult<HarnessPresetSettings> {
    let harness = HarnessId::from(input.harness);
    let name = text(&input.name, "name", 60)?;
    let model = optional_text(input.model.as_deref(), "model", 160)?;
    let reasoning = optional_text(input.reasoning.as_deref(), "reasoning", 60)?;
    let service_tier = optional_text(input.service_tier.as_deref(), "serviceTier", 60)?;
    if model.is_none() && reasoning.is_some() {
        return Err(invalid("reasoning requires a model".to_owned()));
    }
    let _writing = WRITING.lock().await;
    let mut current = read(&app.db).await?;
    name_available(&current, harness, &name, None)?;
    let preset = HarnessPreset {
        id: format!("preset_{}", uuid::Uuid::new_v4()),
        harness,
        name,
        model,
        reasoning,
        service_tier,
        look: None,
    };
    let defaults = &mut current.default_preset_id_by_harness;
    if input.default || defaults.get(harness).is_none() {
        defaults.set(harness, Some(preset.id.clone()));
    }
    current.presets.push(preset);
    save(app, current).await
}

pub async fn update(app: &App, input: UpdatePreset) -> AppResult<HarnessPresetSettings> {
    if input.name.is_none()
        && input.model.is_none()
        && input.reasoning.is_none()
        && input.service_tier.is_none()
        && input.default.is_none()
    {
        return Err(invalid("no preset changes supplied".to_owned()));
    }
    let reference = text(&input.reference, "ref", 160)?;
    let name = optional_text(input.name.as_deref(), "name", 60)?;
    let model = input
        .model
        .map(|model| optional_text(model.as_deref(), "model", 160))
        .transpose()?;
    let reasoning = input
        .reasoning
        .map(|reasoning| optional_text(reasoning.as_deref(), "reasoning", 60))
        .transpose()?;
    let service_tier = input
        .service_tier
        .map(|tier| optional_text(tier.as_deref(), "serviceTier", 60))
        .transpose()?;

    let _writing = WRITING.lock().await;
    let mut current = read(&app.db).await?;
    let preset = require(&current, &reference, input.harness.map(HarnessId::from))?.clone();
    let name = name.unwrap_or_else(|| preset.name.clone());
    name_available(&current, preset.harness, &name, Some(&preset.id))?;
    let model = model.unwrap_or_else(|| preset.model.clone());
    if model.is_none() && reasoning.as_ref().is_some_and(Option::is_some) {
        return Err(invalid("reasoning requires a model".to_owned()));
    }
    let updated = HarnessPreset {
        reasoning: match &model {
            None => None,
            Some(_) => reasoning.unwrap_or_else(|| preset.reasoning.clone()),
        },
        service_tier: service_tier.unwrap_or_else(|| preset.service_tier.clone()),
        name,
        model,
        ..preset.clone()
    };
    let defaults = &mut current.default_preset_id_by_harness;
    match input.default {
        Some(true) => defaults.set(preset.harness, Some(preset.id.clone())),
        Some(false) if defaults.get(preset.harness) == Some(preset.id.as_str()) => {
            defaults.set(preset.harness, None);
        }
        _ => {}
    }
    for candidate in &mut current.presets {
        if candidate.id == preset.id {
            *candidate = updated.clone();
        }
    }
    save(app, current).await
}

/// Deletes a preset. When it was its harness's default, the next preset for
/// that harness becomes the default.
pub async fn remove(app: &App, input: RemovePreset) -> AppResult<HarnessPresetSettings> {
    let reference = text(&input.reference, "ref", 160)?;
    let _writing = WRITING.lock().await;
    let mut current = read(&app.db).await?;
    let preset = require(&current, &reference, input.harness.map(HarnessId::from))?.clone();
    current
        .presets
        .retain(|candidate| candidate.id != preset.id);
    if current.default_preset_id_by_harness.get(preset.harness) == Some(preset.id.as_str()) {
        let next = current
            .presets
            .iter()
            .find(|candidate| candidate.harness == preset.harness)
            .map(|candidate| candidate.id.clone());
        current
            .default_preset_id_by_harness
            .set(preset.harness, next);
    }
    save(app, current).await
}

fn require<'a>(
    settings: &'a HarnessPresetSettings,
    reference: &str,
    harness: Option<HarnessId>,
) -> AppResult<&'a HarnessPreset> {
    find_by_ref(settings, reference, harness).ok_or_else(|| {
        invalid(format!(
            "unknown preset '{reference}'. Available presets: {}",
            available_names(settings, harness)
        ))
    })
}

fn name_available(
    settings: &HarnessPresetSettings,
    harness: HarnessId,
    name: &str,
    except: Option<&str>,
) -> AppResult<()> {
    let clash = settings.presets.iter().any(|candidate| {
        candidate.harness == harness
            && Some(candidate.id.as_str()) != except
            && candidate.name.to_lowercase() == name.to_lowercase()
    });
    if clash {
        return Err(invalid(format!(
            "a {harness} preset named '{name}' already exists"
        )));
    }
    Ok(())
}

/// A preset by ID, else by case-insensitive name, for `harness` if given.
pub fn find_by_ref<'a>(
    settings: &'a HarnessPresetSettings,
    reference: &str,
    harness: Option<HarnessId>,
) -> Option<&'a HarnessPreset> {
    let needle = reference.trim().to_lowercase();
    let scoped = || {
        settings
            .presets
            .iter()
            .filter(move |preset| harness.is_none_or(|harness| preset.harness == harness))
    };
    scoped()
        .find(|preset| preset.id == reference)
        .or_else(|| scoped().find(|preset| preset.name.to_lowercase() == needle))
}

/// `harness`'s default preset, if it has one that exists.
pub fn default_for(settings: &HarnessPresetSettings, harness: HarnessId) -> Option<&HarnessPreset> {
    let id = settings.default_preset_id_by_harness.get(harness)?;
    settings
        .presets
        .iter()
        .find(|preset| preset.id == id && preset.harness == harness)
}

fn available_names(settings: &HarnessPresetSettings, harness: Option<HarnessId>) -> String {
    let names: Vec<String> = settings
        .presets
        .iter()
        .filter(|preset| harness.is_none_or(|harness| preset.harness == harness))
        .map(|preset| format!("{}/{}", preset.harness, preset.name))
        .collect();
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

/// What a launch asked for. Blank strings count as not given.
#[derive(Clone, Debug, Default)]
pub struct LaunchRequest {
    pub harness: Option<HarnessId>,
    /// A preset's ID or name.
    pub preset: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
}

/// The harness and flags a launch uses, and the preset that supplied them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchSelection {
    pub harness: HarnessId,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
    pub preset_id: Option<String>,
    pub preset_name: Option<String>,
}

/// Resolves a launch against the saved presets. A failure is the
/// caller's, and its message says what to pass instead.
pub async fn launch_selection(
    db: &Database,
    request: &LaunchRequest,
) -> AppResult<LaunchSelection> {
    resolve_launch(&read(db).await?, request).map_err(invalid)
}

/// Explicit model and reasoning, else the named or ID preset, else the
/// harness's default preset, else nothing. An explicit service tier beats
/// the preset's. A preset also supplies the harness when none was chosen.
pub fn resolve_launch(
    settings: &HarnessPresetSettings,
    request: &LaunchRequest,
) -> Result<LaunchSelection, String> {
    let given = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let model = given(&request.model);
    let reasoning = given(&request.reasoning);
    let service_tier = given(&request.service_tier);
    let harness = request.harness;

    let preset = match given(&request.preset) {
        None => None,
        Some(reference) => {
            let by_id = settings.presets.iter().find(|candidate| {
                candidate.id == reference
                    && harness.is_none_or(|harness| candidate.harness == harness)
            });
            let preset = match (by_id, harness) {
                (Some(preset), _) => Some(preset),
                (None, Some(harness)) => find_by_ref(settings, &reference, Some(harness)),
                (None, None) => {
                    let needle = reference.to_lowercase();
                    let matches: Vec<&HarnessPreset> = settings
                        .presets
                        .iter()
                        .filter(|preset| preset.name.to_lowercase() == needle)
                        .collect();
                    if matches.len() > 1 {
                        let harnesses: Vec<&str> = matches
                            .iter()
                            .map(|preset| preset.harness.as_str())
                            .collect();
                        return Err(format!(
                            "preset '{reference}' exists for multiple harnesses ({}); pass harness to disambiguate",
                            harnesses.join(", ")
                        ));
                    }
                    matches.first().copied()
                }
            };
            Some(preset.ok_or_else(|| {
                format!(
                    "unknown preset '{reference}'. Available presets: {}",
                    available_names(settings, harness)
                )
            })?)
        }
    };

    let harness = harness
        .or(preset.map(|preset| preset.harness))
        .ok_or_else(|| "harness or preset is required".to_owned())?;

    if model.is_some() {
        return Ok(LaunchSelection {
            harness,
            model,
            reasoning,
            service_tier: service_tier
                .or_else(|| preset.and_then(|preset| preset.service_tier.clone())),
            preset_id: preset.map(|preset| preset.id.clone()),
            preset_name: preset.map(|preset| preset.name.clone()),
        });
    }
    match preset.or_else(|| default_for(settings, harness)) {
        Some(preset) => Ok(LaunchSelection {
            harness,
            model: preset.model.clone(),
            reasoning: preset.reasoning.clone(),
            service_tier: service_tier.or_else(|| preset.service_tier.clone()),
            preset_id: Some(preset.id.clone()),
            preset_name: Some(preset.name.clone()),
        }),
        None => Ok(LaunchSelection {
            harness,
            model: None,
            reasoning: None,
            service_tier,
            preset_id: None,
            preset_name: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(id: &str, harness: HarnessId, name: &str, model: Option<&str>) -> HarnessPreset {
        HarnessPreset {
            id: id.to_owned(),
            harness,
            name: name.to_owned(),
            model: model.map(str::to_owned),
            reasoning: model.map(|_| "high".to_owned()),
            service_tier: (harness == HarnessId::Codex).then(|| "priority".to_owned()),
            look: None,
        }
    }

    fn settings() -> HarnessPresetSettings {
        let mut defaults = DefaultPresetIds::default();
        defaults.set(HarnessId::Codex, Some("c1".to_owned()));
        HarnessPresetSettings {
            presets: vec![
                preset("c1", HarnessId::Codex, "Fast", Some("gpt-5")),
                preset("o1", HarnessId::OpenCode, "fast", Some("zen/x")),
                preset("cl1", HarnessId::Claude, "Deep", Some("opus")),
            ],
            default_preset_id_by_harness: defaults,
        }
    }

    fn request(harness: Option<HarnessId>, preset: Option<&str>) -> LaunchRequest {
        LaunchRequest {
            harness,
            preset: preset.map(str::to_owned),
            ..LaunchRequest::default()
        }
    }

    #[test]
    fn launches_resolve_as_the_typescript_server_did() {
        let settings = settings();
        let deep = resolve_launch(&settings, &request(None, Some(" deep "))).expect("deep");
        assert_eq!(deep.harness, HarnessId::Claude);
        assert_eq!(deep.model.as_deref(), Some("opus"));
        assert_eq!(deep.preset_id.as_deref(), Some("cl1"));

        let fallback =
            resolve_launch(&settings, &request(Some(HarnessId::Codex), None)).expect("default");
        assert_eq!(fallback.preset_name.as_deref(), Some("Fast"));
        assert_eq!(fallback.service_tier.as_deref(), Some("priority"));

        let explicit = resolve_launch(
            &settings,
            &LaunchRequest {
                model: Some(" sonnet ".to_owned()),
                service_tier: Some("default".to_owned()),
                ..request(Some(HarnessId::Codex), Some("Fast"))
            },
        )
        .expect("explicit");
        assert_eq!(explicit.model.as_deref(), Some("sonnet"));
        assert_eq!(explicit.reasoning, None);
        assert_eq!(explicit.service_tier.as_deref(), Some("default"));
        assert_eq!(explicit.preset_id.as_deref(), Some("c1"));

        let none = resolve_launch(&settings, &request(Some(HarnessId::Agy), None)).expect("none");
        assert_eq!(none.preset_id, None);
        assert_eq!(none.model, None);

        assert_eq!(
            resolve_launch(&settings, &request(None, Some("FAST"))),
            Err("preset 'FAST' exists for multiple harnesses (codex, opencode); pass harness to disambiguate".to_owned())
        );
        assert_eq!(
            resolve_launch(&settings, &request(Some(HarnessId::Agy), Some("nope"))),
            Err("unknown preset 'nope'. Available presets: none".to_owned())
        );
        assert_eq!(
            resolve_launch(&settings, &request(None, None)),
            Err("harness or preset is required".to_owned())
        );
    }
}
