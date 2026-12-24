//! A worktree's changes, for review: a summary of its changed files, and one
//! file's old and new contents.

use serde::{Deserialize, Serialize};

use crate::worktrees::Worktree;

/// `branch` is everything on the worktree's branch since it split from the
/// default branch, committed or not; `uncommitted` compares with `HEAD`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(description = "")
)]
#[serde(rename_all = "snake_case")]
pub enum DiffScope {
    #[default]
    Branch,
    Uncommitted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffFileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
}

/// `GET /api/worktrees/{id}/diff`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct DiffQuery {
    #[serde(default)]
    pub scope: Option<DiffScope>,
}

/// `GET /api/worktrees/{id}/diff/file`: `path` as the summary reports it.
#[derive(Clone, Debug, Deserialize)]
pub struct DiffFileQuery {
    pub path: String,
    #[serde(default)]
    pub scope: Option<DiffScope>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFile {
    pub path: String,
    pub previous_path: Option<String>,
    pub status: DiffFileStatus,
    pub additions: u64,
    pub deletions: u64,
    pub binary: bool,
    pub untracked: bool,
    /// For the review's "Exclude docs" filter.
    pub docs: bool,
    /// For the review's "Exclude tests" filter.
    pub tests: bool,
    /// Changes whenever either side's contents may have. Clients cache by it.
    pub version: String,
}

/// The commit compared with. `ref` is the branch whose split point it is,
/// `HEAD` when comparing with `HEAD`, or null before the first commit, when
/// `commit` is the empty tree.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiffBase {
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub commit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiffTotals {
    pub files: u64,
    pub additions: u64,
    pub deletions: u64,
}

/// Files sorted by path. Up to 500 untracked files are listed; `truncated`
/// says there were more.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiffSummary {
    pub worktree: Worktree,
    pub scope: DiffScope,
    pub base: DiffBase,
    pub head: Option<String>,
    pub files: Vec<DiffFile>,
    pub totals: DiffTotals,
    pub truncated: bool,
}

/// Contents are null when a side doesn't exist, and for binary files or
/// files over 1 MiB. A symlink's contents are its target.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFileContents {
    pub path: String,
    pub previous_path: Option<String>,
    pub status: DiffFileStatus,
    pub binary: bool,
    pub too_large: bool,
    pub old_contents: Option<String>,
    pub new_contents: Option<String>,
}
