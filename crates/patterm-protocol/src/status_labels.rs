//! Status labels: a short state pinned on an agent beside its activity,
//! such as "Waiting for review". The owner keeps the list in Settings.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The face palette's hues and graphite, so labels match profile and bot
/// faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(description = "")
)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "statusLabels.ts")]
pub enum StatusLabelColor {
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
    Graphite,
}

impl StatusLabelColor {
    /// Every colour, in the order pickers show them.
    pub const ALL: [Self; 15] = [
        Self::Red,
        Self::Orange,
        Self::Amber,
        Self::Yellow,
        Self::Lime,
        Self::Green,
        Self::Teal,
        Self::Cyan,
        Self::Sky,
        Self::Blue,
        Self::Indigo,
        Self::Violet,
        Self::Purple,
        Self::Pink,
        Self::Graphite,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Amber => "amber",
            Self::Yellow => "yellow",
            Self::Lime => "lime",
            Self::Green => "green",
            Self::Teal => "teal",
            Self::Cyan => "cyan",
            Self::Sky => "sky",
            Self::Blue => "blue",
            Self::Indigo => "indigo",
            Self::Violet => "violet",
            Self::Purple => "purple",
            Self::Pink => "pink",
            Self::Graphite => "graphite",
        }
    }
}

/// Who added a label. Labels an agent made at the user's request say so in
/// Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "statusLabels.ts")]
pub enum StatusLabelCreator {
    #[default]
    User,
    Agent,
}

/// One configured label. `description` says when agents should use it;
/// `status_label_list` shows it to them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "statusLabels.ts")]
pub struct StatusLabel {
    pub id: String,
    pub name: String,
    pub color: StatusLabelColor,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub created_by: StatusLabelCreator,
}

/// `GET /api/settings/status-labels`, and what saving or deleting a label
/// returns: the whole list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "statusLabels.ts")]
pub struct StatusLabelSettings {
    pub labels: Vec<StatusLabel>,
}

/// `POST /api/settings/status-labels`: an `id` edits that label, none adds
/// one. Names are trimmed, 1 to 40 characters and unique ignoring case;
/// descriptions at most 200.
#[derive(Clone, Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "statusLabels.ts")]
pub struct SaveStatusLabel {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub color: StatusLabelColor,
    #[serde(default)]
    #[ts(optional)]
    pub description: Option<String>,
}

/// `PUT /api/processes/{id}/status-label`: pins a label, by id or name, on
/// a running agent, or clears it with `null`.
#[derive(Clone, Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "statusLabels.ts")]
pub struct SetStatusLabel {
    pub label: Option<String>,
}

/// The label an agent now has, or `null`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "statusLabels.ts")]
pub struct PinnedStatusLabel {
    pub label: Option<StatusLabelBadge>,
}

/// A label as it is shown on an agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "statusLabels.ts")]
pub struct StatusLabelBadge {
    pub id: String,
    pub name: String,
    pub color: StatusLabelColor,
}
