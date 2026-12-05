//! Project context: todos, scratchpads, external references and the
//! decision trail, as the context tools and `POST
//! /api/projects/{id}/context/{operation}` return them. Fields keep the
//! snake_case names agents see.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A page of a list read.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct Page<T> {
    pub items: Vec<T>,
    /// Every match, not just this page's.
    #[ts(type = "number")]
    pub total: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "context.ts")]
pub enum TodoStatus {
    Backlog,
    #[default]
    Open,
    InProgress,
    Completed,
}

impl TodoStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Backlog => "backlog",
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "context.ts")]
pub enum TodoPriority {
    Low,
    #[default]
    Medium,
    High,
}

impl TodoPriority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// A todo with who it's assigned to, what blocks it and who holds its
/// lease. Lists leave out `notes` and `created_by_actor`.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct Todo {
    pub id: String,
    pub project_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notes: Option<String>,
    pub status: TodoStatus,
    pub priority: TodoPriority,
    #[ts(type = "number")]
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub created_by_actor: Option<String>,
    /// `user` or agents' sessions, sorted.
    pub assignments: Vec<String>,
    /// Sorted by title.
    pub blockers: Vec<TodoBlocker>,
    /// Null when no live holder has an unexpired lease.
    pub lease: Option<TodoLease>,
    /// Whether a blocker isn't completed.
    pub blocked: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct TodoBlocker {
    pub id: String,
    pub title: String,
    pub status: TodoStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct TodoLease {
    pub holder_actor: String,
    pub holder_session_id: Option<String>,
    /// Unix milliseconds.
    #[ts(type = "number")]
    pub expires_at: i64,
}

/// An acquired or renewed lease. Only its holder sees the token.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct LeaseGrant {
    pub token: String,
    pub holder_actor: String,
    pub holder_session_id: Option<String>,
    /// Unix milliseconds.
    #[ts(type = "number")]
    pub expires_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "context.ts")]
pub enum ScratchpadStatus {
    Active,
    Archived,
}

impl ScratchpadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
        }
    }
}

/// A scratchpad. Lists leave out `body` and `created_by_actor`; a
/// `scratchpad_get` read pages `body` by line and adds `total_lines`,
/// `offset` and `truncated`.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct Scratchpad {
    pub id: String,
    pub project_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub body: Option<String>,
    pub status: ScratchpadStatus,
    #[ts(type = "number")]
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub created_by_actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub total_lines: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub offset: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub truncated: Option<bool>,
}

/// A link to something outside Patterm, shared by everything it's
/// attached to in its project.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct Reference {
    pub id: String,
    pub project_id: String,
    pub url: String,
    /// `generic`, `linear` or `github`.
    pub provider: String,
    /// `generic`, `issue`, `pull_request` or `preview`.
    pub resource_type: String,
    pub external_id: Option<String>,
    pub identifier: Option<String>,
    pub title: Option<String>,
    #[ts(type = "number")]
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
}

/// One entry in the decision trail.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct Decision {
    pub id: String,
    pub project_id: String,
    pub session_id: Option<String>,
    pub created_by_actor: String,
    pub phase: String,
    pub decision: String,
    pub why: String,
    pub evidence: String,
    pub result: String,
    pub supersedes_id: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct StoredDecision {
    pub id: String,
    pub created_at: String,
}

/// One of a session's worktrees: its own working directory first (`own`,
/// with no `linked_at`), then those it links, in link order.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct SessionWorktree {
    pub id: String,
    pub branch: Option<String>,
    pub worktree_path: String,
    pub repo_path: String,
    pub linked_at: Option<String>,
    pub own: bool,
}

/// What a session works on: its assigned todos, attached scratchpads and
/// references, paged, and all its worktrees.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "context.ts")]
pub struct SessionContext {
    pub session_id: String,
    pub todos: Page<Todo>,
    pub scratchpads: Page<Scratchpad>,
    pub references: Page<Reference>,
    pub worktrees: Page<SessionWorktree>,
}
