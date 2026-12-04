//! Settings › About's updates: whether to check, which releases count, and
//! what the last check found. Field names are camelCase, as the TypeScript
//! server sent them.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "updates.ts")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Prerelease,
}

/// Release installs check for updates unless the owner turns it off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export_to = "updates.ts")]
pub struct UpdateSettings {
    #[serde(default = "yes")]
    pub auto_check: bool,
    #[serde(default)]
    pub channel: UpdateChannel,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            channel: UpdateChannel::Stable,
        }
    }
}

const fn yes() -> bool {
    true
}

/// A change to the update settings: fields left out keep their value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "updates.ts")]
pub struct UpdateSettingsChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auto_check: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub channel: Option<UpdateChannel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UncheckedChange {
    #[serde(default, deserialize_with = "present")]
    auto_check: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    channel: Option<UpdateChannel>,
}

impl<'de> Deserialize<'de> for UpdateSettingsChange {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = UncheckedChange::deserialize(deserializer)?;
        Ok(Self {
            auto_check: raw.auto_check,
            channel: raw.channel,
        })
    }
}

impl UpdateSettingsChange {
    #[must_use]
    pub fn apply(self, settings: &UpdateSettings) -> UpdateSettings {
        UpdateSettings {
            auto_check: self.auto_check.unwrap_or(settings.auto_check),
            channel: self.channel.unwrap_or(settings.channel),
        }
    }
}

/// A field that may be left out but not sent as null, as Zod read it.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "updates.ts")]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Installing,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "updates.ts")]
pub struct LatestRelease {
    pub version: String,
    pub prerelease: bool,
    pub published_at: String,
    pub notes_url: String,
    /// The signed package digest for this platform. The owner confirms this
    /// exact digest with the version, so a reissued package needs a new look.
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "updates.ts")]
pub struct UpdateState {
    /// False for a copy built from source, which updates with git.
    pub supported: bool,
    pub current_version: Option<String>,
    pub settings: UpdateSettings,
    pub status: UpdateStatus,
    pub checked_at: Option<String>,
    pub error: Option<String>,
    pub latest: Option<LatestRelease>,
    /// Whether this install can apply the update itself, and why not.
    pub can_apply: bool,
    pub apply_unavailable: Option<String>,
    /// True for desktop installs, where the app must quit before updating.
    pub requires_quit: bool,
    /// What restarting to update stops, for the confirmation.
    pub restart_detail: String,
}

/// Installs the version the owner confirmed, which must still be the latest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "updates.ts")]
pub struct UpdateApply {
    #[ts(type = "true")]
    pub confirmed: bool,
    pub version: String,
    pub sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UncheckedApply {
    confirmed: bool,
    version: String,
    sha256: String,
}

impl<'de> Deserialize<'de> for UpdateApply {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = UncheckedApply::deserialize(deserializer)?;
        if !raw.confirmed {
            return Err(D::Error::custom("confirmed must be true"));
        }
        if raw.version.is_empty() {
            return Err(D::Error::custom("version must not be empty"));
        }
        if raw.sha256.len() != 64
            || !raw
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(D::Error::custom(
                "sha256 must be a lowercase SHA-256 digest",
            ));
        }
        Ok(Self {
            confirmed: true,
            version: raw.version,
            sha256: raw.sha256,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "updates.ts")]
pub struct UpdateApplied {
    /// On the desktop, the caller quits Patterm next; a server restarts itself.
    pub quit: bool,
    pub state: UpdateState,
}
