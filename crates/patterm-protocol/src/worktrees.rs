//! Git worktrees a project works in. Patterm keeps the record; the files and
//! branch belong to Git.

use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "worktrees.ts")]
pub struct Worktree {
    pub id: String,
    pub repo_path: String,
    pub worktree_path: String,
    pub branch: Option<String>,
    /// The paired host it's on; absent for this host's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host: Option<String>,
}

/// `POST /api/projects/{id}/worktrees`: a new worktree on a new branch,
/// `patterm/<name as a slug>` unless named, in `<repository>/.worktrees/<slug>`
/// unless placed.
#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export_to = "worktrees.ts")]
pub struct CreateWorktree {
    pub name: String,
    /// The repository to branch from. Defaults to the project's folder.
    #[serde(default)]
    #[ts(optional)]
    pub repo_path: Option<String>,
    /// Defaults to `HEAD`.
    #[serde(default)]
    #[ts(optional)]
    pub base_ref: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub branch: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub worktree_path: Option<String>,
}

/// `POST /api/projects/{id}/worktrees/link`: registers a worktree that
/// already exists.
#[derive(Clone, Debug, TS)]
#[ts(export_to = "worktrees.ts")]
pub struct LinkWorktree {
    pub worktree_path: String,
    #[ts(optional)]
    pub repo_path: Option<String>,
    /// Absent reads the worktree's current branch; null records none.
    #[ts(optional, type = "string | null")]
    pub branch: Option<Option<String>>,
}

/// [`LinkWorktree`] as sent. Apart, because ts-rs can't read
/// `deserialize_with` or `from`.
#[derive(Deserialize)]
struct LinkWorktreeFields {
    worktree_path: String,
    #[serde(default)]
    repo_path: Option<String>,
    #[serde(default, deserialize_with = "present")]
    branch: Option<Option<String>>,
}

impl<'de> Deserialize<'de> for LinkWorktree {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = LinkWorktreeFields::deserialize(deserializer)?;
        Ok(Self {
            worktree_path: fields.worktree_path,
            repo_path: fields.repo_path,
            branch: fields.branch,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "worktrees.ts")]
pub struct CreatedWorktree {
    pub worktree: Worktree,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "worktrees.ts")]
pub struct WorktreeList {
    pub worktrees: Vec<Worktree>,
}

/// The registration is gone. `deleted` says whether the directory is too;
/// the branch never is.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "worktrees.ts")]
pub struct AbandonedWorktree {
    pub worktree_id: String,
    pub abandoned: bool,
    pub deleted: bool,
}

/// A field that was sent, null or not.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}
