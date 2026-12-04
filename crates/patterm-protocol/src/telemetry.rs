//! Opt-in usage telemetry: the owner's settings, and what a client reports.
//! Only identifiers from Patterm's own code are accepted, never text, apart
//! from a feedback note the owner writes.

use std::collections::BTreeMap;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

/// Where PostHog receives events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "telemetry.ts")]
pub enum TelemetryHost {
    #[default]
    Us,
    Eu,
}

impl TelemetryHost {
    #[must_use]
    pub const fn url(self) -> &'static str {
        match self {
            Self::Us => "https://us.i.posthog.com",
            Self::Eu => "https://eu.i.posthog.com",
        }
    }
}

/// The settings as the client reads them. `epoch` names this opt-in, and is
/// unset while telemetry is off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "telemetry.ts")]
pub struct TelemetrySettings {
    pub enabled: bool,
    pub api_key: String,
    pub host: TelemetryHost,
    #[ts(optional = nullable)]
    pub epoch: Option<String>,
}

/// Turns telemetry on or off.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "telemetry.ts")]
pub struct TelemetrySettingsUpdate {
    pub enabled: bool,
    pub api_key: String,
    pub host: TelemetryHost,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UncheckedUpdate {
    enabled: bool,
    api_key: String,
    host: TelemetryHost,
}

impl<'de> Deserialize<'de> for TelemetrySettingsUpdate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = UncheckedUpdate::deserialize(deserializer)?;
        Ok(Self {
            enabled: raw.enabled,
            api_key: project_key(&raw.api_key).map_err(D::Error::custom)?,
            host: raw.host,
        })
    }
}

/// A PostHog project key, trimmed, or empty.
pub fn project_key(key: &str) -> Result<String, String> {
    let key = key.trim();
    let valid = key.is_empty()
        || key.strip_prefix("phc_").is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        });
    if key.encode_utf16().count() > 200 || !valid {
        return Err("Use a PostHog project API key, which starts with phc_".into());
    }
    Ok(key.to_owned())
}

/// Whether `value` is a UUID in its usual hyphenated form.
#[must_use]
pub fn is_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// An optional field that may be left out but not sent as null, as Zod's
/// `.optional()` reads it.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// A route, component or data-feature name.
fn is_identifier(value: &str) -> bool {
    (1..=120).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.:/+-".contains(&byte))
}

const MAX_COUNT: u32 = 100_000;
const MAX_SECONDS: f64 = 86_400.0;
const MAX_ENTRIES: usize = 2000;

/// What a client counted since its last report, under the opt-in `epoch`.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[ts(export_to = "telemetry.ts")]
pub struct TelemetryRecord {
    pub epoch: String,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    /// Interactions, by feature.
    pub clicks: BTreeMap<String, u32>,
    /// Command palette commands, by kind.
    pub commands: BTreeMap<String, u32>,
    pub views: BTreeMap<String, u32>,
    /// Seconds on each page.
    pub seconds: BTreeMap<String, f64>,
    /// Every component the build ships, so unused ones can be listed.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub components: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UncheckedRecord {
    epoch: String,
    #[serde(default, deserialize_with = "present")]
    app_version: Option<String>,
    #[serde(default)]
    clicks: BTreeMap<String, u32>,
    #[serde(default)]
    commands: BTreeMap<String, u32>,
    #[serde(default)]
    views: BTreeMap<String, u32>,
    #[serde(default)]
    seconds: BTreeMap<String, f64>,
    #[serde(default, deserialize_with = "present")]
    components: Option<Vec<String>>,
}

impl<'de> Deserialize<'de> for TelemetryRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::try_from(UncheckedRecord::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

impl TryFrom<UncheckedRecord> for TelemetryRecord {
    type Error = String;

    fn try_from(raw: UncheckedRecord) -> Result<Self, Self::Error> {
        if !is_uuid(&raw.epoch) {
            return Err("epoch must be a UUID".into());
        }
        if let Some(version) = &raw.app_version {
            let valid = (1..=40).contains(&version.len())
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".+-".contains(&byte));
            if !valid {
                return Err("app_version is not a version".into());
            }
        }
        for counts in [&raw.clicks, &raw.commands, &raw.views] {
            if counts
                .iter()
                .any(|(key, count)| !is_identifier(key) || !(1..=MAX_COUNT).contains(count))
            {
                return Err(format!(
                    "counts must be identifiers with 1 to {MAX_COUNT} uses"
                ));
            }
        }
        if raw
            .seconds
            .iter()
            .any(|(key, seconds)| !is_identifier(key) || !(0.0..=MAX_SECONDS).contains(seconds))
        {
            return Err(format!("seconds must be from 0 to {MAX_SECONDS}"));
        }
        if let Some(components) = &raw.components
            && (components.len() > MAX_ENTRIES
                || !components.iter().all(|name| is_identifier(name)))
        {
            return Err("components must be at most 2000 identifiers".into());
        }
        let entries = raw.clicks.len() + raw.commands.len() + raw.views.len() + raw.seconds.len();
        if entries > MAX_ENTRIES {
            return Err("Too many entries".into());
        }
        Ok(Self {
            epoch: raw.epoch,
            app_version: raw.app_version,
            clicks: raw.clicks,
            commands: raw.commands,
            views: raw.views,
            seconds: raw.seconds,
            components: raw.components,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "telemetry.ts")]
pub enum Sentiment {
    Like,
    Dislike,
}

/// A like or dislike, with an optional note.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[ts(export_to = "telemetry.ts")]
pub struct TelemetryFeedback {
    pub sentiment: Sentiment,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feature: Option<String>,
    pub note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UncheckedFeedback {
    sentiment: Sentiment,
    #[serde(default, deserialize_with = "present")]
    feature: Option<String>,
    #[serde(default)]
    note: String,
}

impl<'de> Deserialize<'de> for TelemetryFeedback {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = UncheckedFeedback::deserialize(deserializer)?;
        if raw
            .feature
            .as_deref()
            .is_some_and(|feature| !is_identifier(feature))
        {
            return Err(D::Error::custom("feature must be an identifier"));
        }
        let note = raw.note.trim().to_owned();
        if note.encode_utf16().count() > 2000 {
            return Err(D::Error::custom("note must be at most 2000 characters"));
        }
        Ok(Self {
            sentiment: raw.sentiment,
            feature: raw.feature,
            note,
        })
    }
}

/// Whether a report or feedback was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "telemetry.ts")]
pub struct TelemetryAccepted {
    pub accepted: bool,
}
