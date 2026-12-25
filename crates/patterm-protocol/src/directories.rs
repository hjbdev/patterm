//! Browsing the server's folders, for choosing a project's.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DirectoryQuery {
    /// Absolute or `~/…`; the home folder when empty.
    pub path: String,
    /// Keeps entries whose name contains this, ignoring case.
    pub filter: String,
    pub show_hidden: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub name: String,
    pub path: String,
    /// The folder is a Git repository.
    pub git: bool,
}
