//! Browsing the server's folders, for choosing a project's.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, Default, Deserialize, TS)]
#[serde(default, rename_all = "camelCase")]
#[ts(export_to = "directories.ts")]
pub struct DirectoryQuery {
    /// Absolute or `~/…`; the home folder when empty.
    #[ts(optional, as = "Option<String>")]
    pub path: String,
    /// Keeps entries whose name contains this, ignoring case.
    #[ts(optional, as = "Option<String>")]
    pub filter: String,
    #[ts(optional, as = "Option<bool>")]
    pub show_hidden: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "directories.ts")]
pub struct DirectoryListing {
    pub path: String,
    /// None at the root.
    pub parent: Option<String>,
    pub home: String,
    /// Folders, by name.
    pub entries: Vec<DirectoryEntry>,
    /// More folders matched than are listed.
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "directories.ts")]
pub struct DirectoryEntry {
    pub name: String,
    pub path: String,
    /// The folder is a Git repository.
    pub git: bool,
}
