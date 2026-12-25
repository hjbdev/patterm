//! Git worktrees a project works in. Patterm keeps the record; the files and
//! branch belong to Git.

use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub id: String,
    pub repo_path: String,
    pub worktree_path: String,
    pub branch: Option<String>,
    /// The paired host it's on; absent for this host's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// `POST /api/projects/{id}/worktrees`: a new worktree on a new branch,
/// `patterm/<name as a slug>` unless named, in `<repository>/.worktrees/<slug>`
/// unless placed.
#[derive(Clone, Debug, Deserialize)]
pub struct CreateWorktree {
    pub name: String,
    /// The repository to branch from. Defaults to the project's folder.
    #[serde(default)]
    pub repo_path: Option<String>,
    /// Defaults to `HEAD`.
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub worktree_path: Option<String>,
}

/// `POST /api/projects/{id}/worktrees/link`: registers a worktree that
/// already exists.
#[derive(Clone, Debug, Deserialize)]
pub struct LinkWorktree {
    pub worktree_path: String,
    #[serde(default)]
    pub repo_path: Option<String>,
    /// Absent reads the worktree's current branch; null records none.
    #[serde(default, deserialize_with = "present")]
    pub branch: Option<Option<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatedWorktree {
    pub worktree: Worktree,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorktreeList {
    pub worktrees: Vec<Worktree>,
}

/// The registration is gone. `deleted` says whether the directory is too;
/// the branch never is.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AbandonedWorktree {
    pub worktree_id: String,
    pub abandoned: bool,
    pub deleted: bool,
}

/// A field that was sent, null or not.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}
