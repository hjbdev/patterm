//! How the sidebar and the top bar arrange one scope's tabs: a project's, or
//! All agents'. Every client shares the owner's layouts.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A named folder of tabs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabFolder {
    /// 1 to 64 letters, digits, `_` or `-`.
    pub id: String,
    /// 1 to 60 characters once trimmed.
    pub name: String,
    /// Grouped by project, the project an empty folder was last put in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// One scope's arrangement as saved, with the revision a save must name.
/// `order` lists tab keys (`agent:<id>`, `process:<id>`) and folders
/// (`folder:<id>`) as they show; a tab `filed` in a folder shows inside it
/// instead, in the order `order` gives.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTabLayout {
    /// 0 until the scope's first save.
    pub revision: i64,
    pub order: Vec<String>,
    pub folders: Vec<TabFolder>,
    pub filed: BTreeMap<String, String>,
}

/// A whole layout, saved over the revision it was edited from. One made
/// on an older revision is refused, and the client reads the layout again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveTabLayout {
    pub base_revision: i64,
    pub order: Vec<String>,
    pub folders: Vec<TabFolder>,
    pub filed: BTreeMap<String, String>,
}
