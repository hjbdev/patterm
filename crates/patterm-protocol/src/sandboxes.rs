//! Sandboxed agent workspaces (Sprites): per-host experimental settings,
//! write-only provider token updates, immutable session placement, async
//! provisioning state, explicit change retrieval, and verified destruction.

use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::Bounded;
use crate::agents::AgentAttachment;
use crate::harnesses::HarnessId;

/// User-facing product label for the sandbox provider.
pub const PROVIDER_LABEL: &str = "Sprites";

/// Default per-host concurrent active sandbox limit.
pub const DEFAULT_MAX_CONCURRENT_SANDBOXES: u8 = 5;

/// Minimum configurable per-host concurrent sandbox limit.
pub const MIN_CONCURRENT_SANDBOXES: u8 = 1;

/// Maximum configurable per-host concurrent sandbox limit.
pub const MAX_CONCURRENT_SANDBOXES_LIMIT: u8 = 50;

/// Harnesses that support sandboxed sessions in phases 1–3.
pub const SUPPORTED_HARNESSES: [HarnessId; 2] = [HarnessId::Codex, HarnessId::Claude];

/// Where an Integrated agent session runs. Immutable once created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "sandboxes.ts")]
pub enum SessionPlacement {
    #[default]
    Local,
    Sandbox,
}

impl SessionPlacement {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Sandbox => "sandbox",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "local" => Some(Self::Local),
            "sandbox" => Some(Self::Sandbox),
            _ => None,
        }
    }
}

/// Backing sandbox provider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "sandboxes.ts")]
pub enum SandboxProvider {
    #[default]
    Sprites,
}

impl SandboxProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sprites => "sprites",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sprites => PROVIDER_LABEL,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sprites" => Some(Self::Sprites),
            _ => None,
        }
    }
}

/// How the remote sandbox workspace was populated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "sandboxes.ts")]
pub enum SandboxSourceKind {
    /// An empty local project directory.
    Empty,
    /// A committed-only Git bundle from `HEAD` (never uncommitted files or `.git/config`).
    GitBundle,
}

impl SandboxSourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::GitBundle => "git-bundle",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "empty" => Some(Self::Empty),
            "git-bundle" => Some(Self::GitBundle),
            _ => None,
        }
    }
}

/// High-level lifecycle state of a sandbox workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "sandboxes.ts")]
pub enum SandboxState {
    Provisioning,
    Ready,
    Cancelling,
    Cancelled,
    Destroying,
    Destroyed,
    Failed,
}

impl SandboxState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Provisioning => "provisioning",
            Self::Ready => "ready",
            Self::Cancelling => "cancelling",
            Self::Cancelled => "cancelled",
            Self::Destroying => "destroying",
            Self::Destroyed => "destroyed",
            Self::Failed => "failed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "provisioning" => Some(Self::Provisioning),
            "ready" => Some(Self::Ready),
            "cancelling" => Some(Self::Cancelling),
            "cancelled" => Some(Self::Cancelled),
            "destroying" => Some(Self::Destroying),
            "destroyed" => Some(Self::Destroyed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    /// Whether this sandbox counts against the host's concurrency limit.
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Provisioning | Self::Ready | Self::Cancelling | Self::Destroying
        )
    }
}

/// Detailed progress phase within a sandbox's lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "sandboxes.ts")]
pub enum SandboxPhase {
    Queued,
    CreatingSprite,
    Bootstrapping,
    SyncingSource,
    StartingAgent,
    Ready,
    Cancelling,
    Destroying,
    Destroyed,
    Failed,
    Cancelled,
}

impl SandboxPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::CreatingSprite => "creating-sprite",
            Self::Bootstrapping => "bootstrapping",
            Self::SyncingSource => "syncing-source",
            Self::StartingAgent => "starting-agent",
            Self::Ready => "ready",
            Self::Cancelling => "cancelling",
            Self::Destroying => "destroying",
            Self::Destroyed => "destroyed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "creating-sprite" => Some(Self::CreatingSprite),
            "bootstrapping" => Some(Self::Bootstrapping),
            "syncing-source" => Some(Self::SyncingSource),
            "starting-agent" => Some(Self::StartingAgent),
            "ready" => Some(Self::Ready),
            "cancelling" => Some(Self::Cancelling),
            "destroying" => Some(Self::Destroying),
            "destroyed" => Some(Self::Destroyed),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// Per-host owner settings for Experimental › Sandboxes (`sandboxes.settings.v1`).
///
/// Off by default. Disabling blocks new sandbox launches only; existing
/// sandbox sessions and workspaces remain accessible for inspection,
/// resume, change retrieval, and explicit destruction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default, rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxSettings {
    pub enabled: bool,
    pub default_placement: SessionPlacement,
    /// Configurable concurrent sandbox cap (`1..=50`, default `5`).
    #[ts(type = "number")]
    pub max_concurrent: Bounded<MIN_CONCURRENT_SANDBOXES, MAX_CONCURRENT_SANDBOXES_LIMIT>,
}

impl Default for SandboxSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            default_placement: SessionPlacement::Sandbox,
            max_concurrent: Bounded::new(DEFAULT_MAX_CONCURRENT_SANDBOXES),
        }
    }
}

/// `GET /api/settings/sandboxes`, `PUT /api/settings/sandboxes`, and
/// `PUT`/`DELETE /api/settings/sandboxes/token`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxSettingsView {
    /// Positive capability signal so clients know this host supports sandboxes.
    pub supported: bool,
    pub settings: SandboxSettings,
    pub provider_label: String,
    pub token_configured: bool,
    pub token_readable: bool,
    pub token_updated_at: Option<String>,
    pub supported_harnesses: Vec<HarnessId>,
    pub default_max_concurrent: u32,
    pub max_concurrent_min: u32,
    pub max_concurrent_max: u32,
    pub active_count: u32,
    pub can_launch_new: bool,
    pub effective_default_placement: SessionPlacement,
    /// Sandboxes that still exist or lack verified remote cleanup, which
    /// token removal/replacement would risk stranding unless destroyed first.
    pub existing_sandboxes_count: u32,
}

/// `PUT /api/settings/sandboxes/token`: write-only Sprites token provision,
/// replacement, or removal (`null`). Never returned or logged.
///
/// Intentionally omits `#[derive(Debug)]`; its manual `Debug` redacts the token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxTokenUpdate {
    pub token: Option<String>,
    /// Required to delete or replace a readable token while existing or
    /// unverified sandboxes remain on this host.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub force: bool,
}

impl fmt::Debug for SandboxTokenUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SandboxTokenUpdate")
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("force", &self.force)
            .finish()
    }
}

/// Query parameters for `DELETE /api/settings/sandboxes/token`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "sandboxes.ts")]
pub struct DeleteSandboxTokenQuery {
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub force: bool,
}

/// `POST /api/sandboxes/launch`: dedicated launch route for sandboxed agents.
///
/// Using a dedicated route guarantees that targeting an older server or paired
/// host without sandbox support fails closed (404/403) instead of silently
/// ignoring a `placement` field and launching locally.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "sandboxes.ts")]
pub struct LaunchSandboxAgent {
    #[serde(default)]
    #[ts(optional)]
    pub harness: Option<HarnessId>,
    #[serde(default)]
    #[ts(optional)]
    pub preset: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub reasoning: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub service_tier: Option<String>,
    pub project_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub worktree_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
    /// Queued immediately during async provisioning and delivered once ready.
    #[serde(default)]
    #[ts(optional)]
    pub initial_prompt: Option<String>,
    #[serde(default)]
    #[ts(as = "Option<Vec<AgentAttachment>>", optional)]
    pub initial_attachments: Vec<AgentAttachment>,
}

/// `POST /api/sandboxes/launch` response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct LaunchedSandboxAgent {
    pub session_id: String,
    pub process_id: String,
    pub harness: String,
    pub name: String,
    pub placement: SessionPlacement,
    pub sandbox_id: String,
    pub sandbox: SandboxWorkspace,
}

/// `GET /api/projects/{project}/sandbox-eligibility`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxEligibilityQuery {
    #[serde(default)]
    #[ts(optional)]
    pub worktree_id: Option<String>,
}

/// Whether a project/worktree directory meets the source preconditions for
/// launching a new sandbox (empty folder or committed Git repository).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxEligibility {
    pub eligible: bool,
    pub source_kind: Option<SandboxSourceKind>,
    pub base_commit: Option<String>,
    pub reason: Option<String>,
}

/// `GET /api/sandboxes` query parameters.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxListQuery {
    #[serde(default)]
    #[ts(optional)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub include_destroyed: Option<bool>,
}

/// Compact sandbox summary carried on [`SessionDto`](crate::workbench::SessionDto).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SessionSandboxSummary {
    pub sandbox_id: String,
    pub provider_label: String,
    pub sprite_name: String,
    pub state: SandboxState,
    pub phase: SandboxPhase,
    pub status_message: Option<String>,
    pub error: Option<String>,
    pub source_kind: SandboxSourceKind,
    pub base_commit: Option<String>,
    pub cleanup_verified: bool,
    pub last_retrieved_at: Option<String>,
    pub updated_at: String,
    /// Immutable host branch assigned to Git-backed sandboxes (`patterm/sb-<id>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assigned_branch: Option<String>,
    /// Commit SHA last imported to the host's assigned branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub imported_commit: Option<String>,
    /// Commit SHA last pushed to `origin` on the assigned branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pushed_commit: Option<String>,
    /// Pull request URL opened on the host via `gh` or `tea`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pr_url: Option<String>,
    /// True when the latest retrieval includes an undismissed agent publish request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub has_publish_request: Option<bool>,
}

/// Summary of an explicit owner-triggered change retrieval from a sandbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxRetrievalSummary {
    pub id: String,
    pub sandbox_id: String,
    pub source_kind: SandboxSourceKind,
    pub retrieved_at: String,
    pub remote_head: Option<String>,
    pub remote_branch: Option<String>,
    pub base_commit: Option<String>,
    pub changed_files: Vec<String>,
    pub patch_path: Option<String>,
    #[ts(type = "number")]
    pub patch_bytes: u64,
    pub patch_sha256: Option<String>,
    pub bundle_path: Option<String>,
    #[ts(type = "number")]
    pub bundle_bytes: u64,
    pub archive_path: Option<String>,
    #[ts(type = "number")]
    pub archive_bytes: u64,
    pub archive_sha256: Option<String>,
    pub clean_apply_verified: Option<bool>,
    /// Number of commits beyond `base_commit` captured in `commits.bundle`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commit_count: Option<u32>,
    /// Whether separate uncommitted changes exist in `changes.patch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub has_dirty_patch: Option<bool>,
    /// Optional review-only agent publish request captured via `patterm-publish`
    /// (stored strictly outside the repository checkout).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub publish_request: Option<SandboxPublishRequest>,
}

/// Full persisted record of a sandbox workspace and its live capabilities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxWorkspace {
    pub id: String,
    pub project_id: String,
    pub session_id: String,
    pub process_id: String,
    pub worktree_id: Option<String>,
    pub harness: HarnessId,
    pub provider: SandboxProvider,
    pub provider_label: String,
    pub sprite_name: String,
    pub sprite_id: Option<String>,
    pub state: SandboxState,
    pub phase: SandboxPhase,
    pub status_message: Option<String>,
    pub error: Option<String>,
    pub source_kind: SandboxSourceKind,
    pub source_path: String,
    pub base_commit: Option<String>,
    pub remote_dir: String,
    pub can_resume: bool,
    pub can_retrieve: bool,
    pub can_cancel: bool,
    pub can_destroy: bool,
    pub cleanup_verified: bool,
    pub cleanup_verified_at: Option<String>,
    pub last_retrieval: Option<SandboxRetrievalSummary>,
    pub created_at: String,
    pub ready_at: Option<String>,
    pub destroyed_at: Option<String>,
    pub updated_at: String,
    /// The paired host that owns this sandbox; absent for this host's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host: Option<String>,
    /// Immutable host branch assigned to Git-backed sandboxes (`patterm/sb-<id>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assigned_branch: Option<String>,
    /// Commit SHA last imported to the host's assigned branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub imported_commit: Option<String>,
    /// Commit SHA last pushed to `origin` on the assigned branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pushed_commit: Option<String>,
    /// Pull request URL opened on the host via `gh` or `tea`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pr_url: Option<String>,
    /// True when the latest retrieval includes an undismissed agent publish request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub has_publish_request: Option<bool>,
}

/// `GET /api/sandboxes`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxList {
    pub sandboxes: Vec<SandboxWorkspace>,
}

/// `POST /api/sandboxes/{sandbox}/retrieve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxRetrievalResult {
    pub sandbox: SandboxWorkspace,
    pub retrieval: SandboxRetrievalSummary,
    pub patch_preview: Option<String>,
}

/// `GET /api/sandboxes/{sandbox}/retrievals/{retrieval}/patch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxPatch {
    pub retrieval_id: String,
    pub patch: String,
    pub truncated: bool,
}

/// `POST /api/sandboxes/{sandbox}/destroy`: requires explicit confirmation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export_to = "sandboxes.ts")]
pub struct DestroySandbox {
    pub confirm: bool,
    #[serde(default)]
    #[ts(optional)]
    pub confirm_name: Option<String>,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub force: bool,
}

/// `POST /api/sandboxes/{sandbox}/destroy` response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxDestroyResult {
    pub sandbox: SandboxWorkspace,
    pub verified_deleted: bool,
}

/// `POST /api/sandboxes/{sandbox}/resume` response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxResumed {
    pub sandbox: SandboxWorkspace,
    pub session_id: String,
    pub process_id: String,
    pub harness: String,
    pub name: String,
    pub replaced_process_id: String,
}

// ---------------------------------------------------------------------------
// Git bring-forward: host-owned import, push, PR creation, and review-only
// agent publish requests.

/// Git hosting provider detected from the host repository's `origin` remote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "sandboxes.ts")]
pub enum SandboxGitProvider {
    Github,
    Gitea,
    #[default]
    Unsupported,
}

impl SandboxGitProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Gitea => "gitea",
            Self::Unsupported => "unsupported",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "github" => Some(Self::Github),
            "gitea" => Some(Self::Gitea),
            "unsupported" => Some(Self::Unsupported),
            _ => None,
        }
    }
}

/// One commit beyond `base_commit` captured in a retrieval's Git bundle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxGitCommit {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    pub author_name: String,
    pub authored_at: String,
}

/// Optional structured publish request recorded via `patterm-publish` strictly
/// outside the Sprite checkout and captured during retrieval. Treated strictly
/// as review-only UI defaults; never specifies remote, target ref, force flags,
/// or credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxPublishRequest {
    pub retrieval_id: String,
    /// Optional agent hint: `"push-branch"` or `"open-pr"`. Review-only default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub action: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub base_branch: Option<String>,
    pub summary: Option<String>,
    pub requested_commit: Option<String>,
    pub draft: bool,
    pub matches_retrieval_head: bool,
    pub dismissed: bool,
    pub captured_at: String,
}

/// A pull request opened on the host via native `gh` or `tea`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxGitPullRequest {
    pub provider: SandboxGitProvider,
    pub url: String,
    pub number: Option<String>,
    pub title: String,
    pub base_branch: String,
    pub head_branch: String,
    pub commit_sha: String,
    pub draft: bool,
    pub opened_at: String,
    pub reference_id: Option<String>,
}

/// Whether a deliberate Git action can currently proceed, or why it is blocked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxGitActionPreflight {
    pub allowed: bool,
    pub reason: Option<String>,
}

/// `GET /api/sandboxes/{sandbox}/git`: live host-validated Git bring-forward
/// status and preflight metadata for Rune confirmation flows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxGitStatus {
    pub sandbox_id: String,
    pub host_name: String,
    pub assigned_branch: String,
    pub repo_valid: bool,
    pub repo_error: Option<String>,
    pub repo_path: String,
    pub origin_url: Option<String>,
    pub origin_push_url: Option<String>,
    pub origin_valid: bool,
    pub origin_error: Option<String>,
    /// Server-derived SHA-256 fingerprint of the validated host repo, origin
    /// fetch/push destination, and PR target (never contains credentials).
    /// Echoed back on push and PR confirmations so destination drift fails closed.
    pub target_fingerprint: Option<String>,
    pub pr_provider: SandboxGitProvider,
    pub pr_repo_slug: Option<String>,
    pub pr_cli: Option<String>,
    pub pr_cli_available: bool,
    pub pr_unavailable_reason: Option<String>,
    pub default_base_branch: Option<String>,
    pub base_branch_candidates: Vec<String>,
    pub base_commit: Option<String>,
    pub latest_retrieval_id: Option<String>,
    pub latest_retrieved_at: Option<String>,
    pub retrieved_head: Option<String>,
    pub commits: Vec<SandboxGitCommit>,
    pub commit_count: u32,
    pub committed_files: Vec<String>,
    pub dirty_files: Vec<String>,
    pub has_dirty_patch: bool,
    #[ts(type = "number")]
    pub dirty_patch_bytes: u64,
    pub dirty_patch_sha256: Option<String>,
    pub local_branch_head: Option<String>,
    pub imported_commit: Option<String>,
    pub imported_retrieval_id: Option<String>,
    pub imported_at: Option<String>,
    pub local_branch_diverged: bool,
    pub pushed_commit: Option<String>,
    pub pushed_retrieval_id: Option<String>,
    pub pushed_at: Option<String>,
    pub pull_request: Option<SandboxGitPullRequest>,
    pub publish_request: Option<SandboxPublishRequest>,
    pub import_preflight: SandboxGitActionPreflight,
    pub push_preflight: SandboxGitActionPreflight,
    pub open_pr_preflight: SandboxGitActionPreflight,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host: Option<String>,
}

/// `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/import`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export_to = "sandboxes.ts")]
pub struct ImportSandboxCommits {
    pub confirm: bool,
    pub expected_commit: String,
}

/// `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/import` response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxGitImportResult {
    pub status: SandboxGitStatus,
    pub branch: String,
    pub imported_commit: String,
    pub commit_count: u32,
    pub dirty_patch_preserved: bool,
}

/// `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/push`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export_to = "sandboxes.ts")]
pub struct PushSandboxBranch {
    pub confirm: bool,
    pub expected_commit: String,
    pub branch: String,
    /// Exact `targetFingerprint` from the reviewed `SandboxGitStatus`.
    pub expected_target_fingerprint: String,
}

/// `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/push` response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxGitPushResult {
    pub status: SandboxGitStatus,
    pub remote: String,
    pub branch: String,
    pub pushed_commit: String,
}

/// `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/pr`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export_to = "sandboxes.ts")]
pub struct OpenSandboxPullRequest {
    pub confirm: bool,
    pub expected_commit: String,
    pub head_branch: String,
    pub base_branch: String,
    pub title: String,
    pub body: String,
    /// Exact `targetFingerprint` from the reviewed `SandboxGitStatus`.
    pub expected_target_fingerprint: String,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub draft: bool,
}

/// `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/pr` response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "sandboxes.ts")]
pub struct SandboxGitPrResult {
    pub status: SandboxGitStatus,
    pub pull_request: SandboxGitPullRequest,
}
