//! Git bring-forward state for sandboxed workspaces (Sprites): live host Git
//! status & preflight inspection, committed vs uncommitted diff previews,
//! review-only agent publish request handling, and deliberate owner-confirmed
//! import, push, and GitHub/Gitea PR creation bound to server-derived target
//! fingerprints.

use patterm_protocol::sandboxes::{
    ImportSandboxCommits, OpenSandboxPullRequest, PushSandboxBranch, SandboxGitActionPreflight,
    SandboxGitCommit, SandboxGitImportResult, SandboxGitPrResult, SandboxGitProvider,
    SandboxGitPullRequest, SandboxGitPushResult, SandboxGitStatus, SandboxPatch,
    SandboxPublishRequest,
};
use rune::TextEdit;
use serde_json::Value;

use super::sandboxes::sandbox_action_path;
use super::{AppState, ConnState, url_encode_component};
use crate::net::NetCommand;

/// Which diff preview tab is active inside the Git & Publish modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitDiffTab {
    Committed,
    Uncommitted,
}

/// In-flight explicit owner action inside the Git & Publish modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitActionKind {
    Import,
    Push,
    OpenPr,
    DismissRequest,
}

impl GitActionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Import => "Importing commits…",
            Self::Push => "Pushing branch…",
            Self::OpenPr => "Creating pull request…",
            Self::DismissRequest => "Dismissing request…",
        }
    }
}

/// Deliberate confirmation step pinned to the exact host, repo, branch,
/// revision SHA, and server-derived target fingerprint reviewed by the owner.
#[derive(Clone, Debug)]
pub enum GitConfirmStep {
    Import {
        retrieval_id: String,
        expected_commit: String,
        host_name: String,
        repo_path: String,
        branch: String,
        commit_count: u32,
        dirty_preserved: bool,
    },
    Push {
        retrieval_id: String,
        expected_commit: String,
        expected_target_fingerprint: String,
        host_name: String,
        repo_path: String,
        origin_target: String,
        branch: String,
        dirty_preserved: bool,
    },
    OpenPr {
        retrieval_id: String,
        expected_commit: String,
        expected_target_fingerprint: String,
        host_name: String,
        repo_path: String,
        provider: SandboxGitProvider,
        cli_name: String,
        repo_target: String,
        head_branch: String,
        base_branch: Box<TextEdit>,
        title: Box<TextEdit>,
        body: Box<TextEdit>,
        draft: bool,
        prefilled_from_request: bool,
        request_head_mismatch: bool,
        dirty_preserved: bool,
    },
}

impl GitConfirmStep {
    pub fn text_focused(&self) -> bool {
        match self {
            Self::OpenPr {
                base_branch,
                title,
                body,
                ..
            } => base_branch.focused || title.focused || body.focused,
            Self::Import { .. } | Self::Push { .. } => false,
        }
    }
}

/// Open Git & Publish modal for a Git-backed sandbox workspace.
#[derive(Clone, Debug)]
pub struct SandboxGitModal {
    pub sandbox_id: String,
    pub sprite_name: String,
    pub host: Option<String>,
    pub diff_tab: GitDiffTab,
    pub committed_patch: Option<String>,
    pub committed_patch_retrieval_id: Option<String>,
    pub committed_patch_truncated: bool,
    pub committed_patch_loading: bool,
    pub committed_patch_seq: Option<u64>,
    pub committed_patch_error: Option<String>,
    pub dirty_patch: Option<String>,
    pub dirty_patch_retrieval_id: Option<String>,
    pub dirty_patch_truncated: bool,
    pub dirty_patch_loading: bool,
    pub dirty_patch_seq: Option<u64>,
    pub dirty_patch_error: Option<String>,
    pub confirm_step: Option<GitConfirmStep>,
    pub busy: Option<GitActionKind>,
    pub error: Option<String>,
    pub notice: Option<String>,
}

impl SandboxGitModal {
    pub fn text_focused(&self) -> bool {
        self.confirm_step.as_ref().is_some_and(GitConfirmStep::text_focused)
    }

    /// Clear cached diff previews and invalidate any in-flight diff requests so
    /// an older retrieval's diff can never populate or remain visible under a
    /// newer retrieval's status.
    pub fn invalidate_patches(&mut self) {
        self.committed_patch = None;
        self.committed_patch_retrieval_id = None;
        self.committed_patch_truncated = false;
        self.committed_patch_loading = false;
        self.committed_patch_seq = None;
        self.committed_patch_error = None;
        self.dirty_patch = None;
        self.dirty_patch_retrieval_id = None;
        self.dirty_patch_truncated = false;
        self.dirty_patch_loading = false;
        self.dirty_patch_seq = None;
        self.dirty_patch_error = None;
    }

    /// Return the cached committed diff ONLY when its verified `retrieval_id`
    /// matches the current status's `latest_retrieval_id`.
    pub fn matching_committed_patch(&self, expected_retrieval_id: Option<&str>) -> Option<&str> {
        let expected = expected_retrieval_id?;
        (self.committed_patch_retrieval_id.as_deref() == Some(expected))
            .then_some(self.committed_patch.as_deref())
            .flatten()
    }

    /// Return the cached uncommitted dirty patch ONLY when its verified
    /// `retrieval_id` matches the current status's `latest_retrieval_id`.
    pub fn matching_dirty_patch(&self, expected_retrieval_id: Option<&str>) -> Option<&str> {
        let expected = expected_retrieval_id?;
        (self.dirty_patch_retrieval_id.as_deref() == Some(expected))
            .then_some(self.dirty_patch.as_deref())
            .flatten()
    }

    /// True if any cached preview belongs to a retrieval other than `expected`.
    pub fn has_mismatched_patch(&self, expected_retrieval_id: Option<&str>) -> bool {
        let committed_mismatch = self.committed_patch.is_some()
            && self.committed_patch_retrieval_id.as_deref() != expected_retrieval_id;
        let dirty_mismatch = self.dirty_patch.is_some()
            && self.dirty_patch_retrieval_id.as_deref() != expected_retrieval_id;
        committed_mismatch || dirty_mismatch
    }
}

pub fn git_provider_label(provider: SandboxGitProvider) -> &'static str {
    match provider {
        SandboxGitProvider::Github => "GitHub",
        SandboxGitProvider::Gitea => "Gitea",
        SandboxGitProvider::Unsupported => "Unsupported",
    }
}

pub fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// Offline demo Git status for `sandbox_demo_1` (never instantiated in live mode).
pub fn demo_git_status() -> SandboxGitStatus {
    SandboxGitStatus {
        sandbox_id: "sandbox_demo_1".into(),
        host_name: "workstation".into(),
        assigned_branch: "patterm/sb-demo_1".into(),
        repo_valid: true,
        repo_error: None,
        repo_path: "/srv/repos/patterm-desktop".into(),
        origin_url: Some("https://github.com/example/patterm-desktop.git".into()),
        origin_push_url: Some("https://github.com/example/patterm-desktop.git".into()),
        origin_valid: true,
        origin_error: None,
        pr_provider: SandboxGitProvider::Github,
        pr_repo_slug: Some("github.com/example/patterm-desktop".into()),
        pr_cli: Some("gh".into()),
        pr_cli_available: true,
        pr_unavailable_reason: None,
        default_base_branch: Some("main".into()),
        base_branch_candidates: vec!["main".into(), "develop".into()],
        target_fingerprint: Some("demo-target-fp-8f2a9c4e1b7d".into()),
        base_commit: Some("a1b2c3d4e5f678901234567890abcdef12345678".into()),
        latest_retrieval_id: Some("ret_demo_1".into()),
        latest_retrieved_at: Some("2026-12-23T19:45:00Z".into()),
        retrieved_head: Some("f0e1d2c3b4a596870123456789abcdef87654321".into()),
        commits: vec![
            SandboxGitCommit {
                sha: "f0e1d2c3b4a596870123456789abcdef87654321".into(),
                short_sha: "f0e1d2c".into(),
                subject: "Surface Git bring-forward controls in Rune UI".into(),
                author_name: "Codex Sandbox".into(),
                authored_at: "2026-12-23T19:40:00Z".into(),
            },
            SandboxGitCommit {
                sha: "c9d8e7f6a5b4c3d2e1f09876543210fedcba9876".into(),
                short_sha: "c9d8e7f".into(),
                subject: "Add assigned branch summary projection".into(),
                author_name: "Codex Sandbox".into(),
                authored_at: "2026-12-23T19:28:00Z".into(),
            },
        ],
        commit_count: 2,
        committed_files: vec![
            "ui/crates/patterm-ui/src/views/sandboxes.rs".into(),
            "ui/crates/patterm-ui/src/views/settings/sandboxes.rs".into(),
        ],
        dirty_files: vec!["ui/crates/patterm-ui/src/views/settings.rs".into()],
        has_dirty_patch: true,
        dirty_patch_bytes: 412,
        dirty_patch_sha256: Some("e3b0c44298fc1c14".into()),
        local_branch_head: None,
        imported_commit: None,
        imported_retrieval_id: None,
        imported_at: None,
        local_branch_diverged: false,
        pushed_commit: None,
        pushed_retrieval_id: None,
        pushed_at: None,
        pull_request: None,
        publish_request: Some(SandboxPublishRequest {
            retrieval_id: "ret_demo_1".into(),
            action: Some("open-pr".into()),
            title: Some("Add Sprites sandbox Git bring-forward UI".into()),
            body: Some(
                "Adds assigned branch visibility, committed vs uncommitted diff review, host branch import, explicit origin push, and GitHub/Gitea PR creation with deliberate confirmation."
                    .into(),
            ),
            base_branch: Some("main".into()),
            summary: Some("2 commits ready on patterm/sb-demo_1 for review and PR.".into()),
            requested_commit: Some("f0e1d2c3b4a596870123456789abcdef87654321".into()),
            draft: false,
            matches_retrieval_head: true,
            dismissed: false,
            captured_at: "2026-12-23T19:45:00Z".into(),
        }),
        import_preflight: SandboxGitActionPreflight {
            allowed: true,
            reason: None,
        },
        push_preflight: SandboxGitActionPreflight {
            allowed: false,
            reason: Some("Import retrieved commits into patterm/sb-demo_1 first.".into()),
        },
        open_pr_preflight: SandboxGitActionPreflight {
            allowed: false,
            reason: Some("Push the reviewed commit to origin before creating a pull request.".into()),
        },
        host: None,
    }
}

impl AppState {
    /// Cached `SandboxGitStatus` for one sandbox, if fetched.
    pub fn sandbox_git_status(&self, sandbox_id: &str) -> Option<&SandboxGitStatus> {
        self.sandboxes.git_statuses.get(sandbox_id)
    }

    /// Fetch live host-validated Git status (`GET /api/sandboxes/{sandbox}/git`).
    pub fn sandbox_git_fetch(&mut self, sandbox_id: &str, host: Option<&str>) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let seq = {
            let entry = self.sandboxes.git_status_seq.entry(sandbox_id.to_owned()).or_insert(0);
            *entry = entry.wrapping_add(1);
            *entry
        };
        self.sandboxes.git_loading.insert(sandbox_id.to_owned());
        self.sandboxes.git_errors.remove(sandbox_id);
        net.send(NetCommand::HttpGet {
            id: format!("sandbox:git_status:{seq}:{sandbox_id}"),
            path: sandbox_action_path(sandbox_id, "/git", host),
        });
    }

    /// Open the deliberate Git & Publish modal for a Git-backed sandbox.
    /// Never silently imports, pushes, or creates a PR.
    pub fn sandbox_open_git_modal(&mut self, sandbox_id: &str) {
        let (sprite_name, host) = self.sandbox_identity_for_git(sandbox_id);
        self.sandboxes.patch_seq = self.sandboxes.patch_seq.wrapping_add(1);
        self.sandboxes.retrieval_modal = None;
        self.sandboxes.git_patch_seq = self.sandboxes.git_patch_seq.wrapping_add(1);
        let demo_ret_id = (self.conn == ConnState::Demo).then(|| {
            self.sandboxes
                .git_statuses
                .get(sandbox_id)
                .and_then(|st| st.latest_retrieval_id.clone())
                .unwrap_or_else(|| "ret_demo_1".into())
        });
        let demo_committed = (self.conn == ConnState::Demo).then(|| {
            "diff --git a/ui/crates/patterm-ui/src/views/sandboxes.rs b/ui/crates/patterm-ui/src/views/sandboxes.rs\n--- a/ui/crates/patterm-ui/src/views/sandboxes.rs\n+++ b/ui/crates/patterm-ui/src/views/sandboxes.rs\n@@ -12,3 +12,5 @@\n+// Surface assigned branch and committed vs uncommitted status\n"
                .to_owned()
        });
        let demo_dirty = (self.conn == ConnState::Demo).then(|| {
            "diff --git a/ui/crates/patterm-ui/src/views/settings.rs b/ui/crates/patterm-ui/src/views/settings.rs\n--- a/ui/crates/patterm-ui/src/views/settings.rs\n+++ b/ui/crates/patterm-ui/src/views/settings.rs\n@@ -10,3 +10,4 @@\n+// Uncommitted scratch tweak (kept in separate dirty patch)\n"
                .to_owned()
        });
        self.sandboxes.git_modal = Some(SandboxGitModal {
            sandbox_id: sandbox_id.to_owned(),
            sprite_name,
            host: host.clone(),
            diff_tab: GitDiffTab::Committed,
            committed_patch: demo_committed,
            committed_patch_retrieval_id: demo_ret_id.clone(),
            committed_patch_truncated: false,
            committed_patch_loading: false,
            committed_patch_seq: None,
            committed_patch_error: None,
            dirty_patch: demo_dirty,
            dirty_patch_retrieval_id: demo_ret_id,
            dirty_patch_truncated: false,
            dirty_patch_loading: false,
            dirty_patch_seq: None,
            dirty_patch_error: None,
            confirm_step: None,
            busy: None,
            error: None,
            notice: None,
        });
        if self.conn == ConnState::Live {
            self.sandbox_git_fetch(sandbox_id, host.as_deref());
            self.sandbox_git_load_active_diff();
        }
    }

    pub fn sandbox_close_git_modal(&mut self) {
        self.sandboxes.git_patch_seq = self.sandboxes.git_patch_seq.wrapping_add(1);
        self.sandboxes.git_modal = None;
    }

    pub fn sandbox_git_select_diff_tab(&mut self, tab: GitDiffTab) {
        if let Some(modal) = self.sandboxes.git_modal.as_mut() {
            modal.diff_tab = tab;
        }
        if self.conn == ConnState::Live {
            self.sandbox_git_load_active_diff();
        }
    }

    /// Fetch committed-only diff (`GET .../commits-patch`) or uncommitted dirty
    /// patch (`GET .../patch`) for the modal's active diff tab.
    pub fn sandbox_git_load_active_diff(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(modal) = self.sandboxes.git_modal.as_ref() else {
            return;
        };
        let sandbox_id = modal.sandbox_id.clone();
        let host = modal.host.clone();
        let tab = modal.diff_tab;
        let Some(status) = self.sandboxes.git_statuses.get(&sandbox_id) else {
            return;
        };
        if status.sandbox_id != sandbox_id || status.host != host {
            return;
        }
        let Some(retrieval_id) = status.latest_retrieval_id.clone() else {
            return;
        };
        if modal.has_mismatched_patch(Some(retrieval_id.as_str()))
            && let Some(m) = self.sandboxes.git_modal.as_mut()
        {
            self.sandboxes.git_patch_seq = self.sandboxes.git_patch_seq.wrapping_add(1);
            m.invalidate_patches();
        }
        let Some(modal) = self.sandboxes.git_modal.as_ref() else {
            return;
        };
        let (already_loaded, loading, has_data) = match tab {
            GitDiffTab::Committed => (
                modal.matching_committed_patch(Some(retrieval_id.as_str())).is_some(),
                modal.committed_patch_loading,
                status.commit_count > 0,
            ),
            GitDiffTab::Uncommitted => (
                modal.matching_dirty_patch(Some(retrieval_id.as_str())).is_some(),
                modal.dirty_patch_loading,
                status.has_dirty_patch,
            ),
        };
        if already_loaded || loading || !has_data {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        self.sandboxes.git_patch_seq = self.sandboxes.git_patch_seq.wrapping_add(1);
        let seq = self.sandboxes.git_patch_seq;
        if let Some(modal) = self.sandboxes.git_modal.as_mut() {
            match tab {
                GitDiffTab::Committed => {
                    modal.committed_patch = None;
                    modal.committed_patch_retrieval_id = None;
                    modal.committed_patch_truncated = false;
                    modal.committed_patch_loading = true;
                    modal.committed_patch_seq = Some(seq);
                    modal.committed_patch_error = None;
                }
                GitDiffTab::Uncommitted => {
                    modal.dirty_patch = None;
                    modal.dirty_patch_retrieval_id = None;
                    modal.dirty_patch_truncated = false;
                    modal.dirty_patch_loading = true;
                    modal.dirty_patch_seq = Some(seq);
                    modal.dirty_patch_error = None;
                }
            }
        }
        let (kind, suffix) = match tab {
            GitDiffTab::Committed => (
                "git_commits_patch",
                format!("/retrievals/{}/commits-patch", url_encode_component(&retrieval_id)),
            ),
            GitDiffTab::Uncommitted => (
                "git_dirty_patch",
                format!("/retrievals/{}/patch", url_encode_component(&retrieval_id)),
            ),
        };
        net.send(NetCommand::HttpGet {
            id: format!("sandbox:{kind}:{seq}:{sandbox_id}"),
            path: sandbox_action_path(&sandbox_id, &suffix, host.as_deref()),
        });
    }

    fn verify_modal_preview_matches_retrieval(&mut self, retrieval_id: &str) -> bool {
        let mismatched = self
            .sandboxes
            .git_modal
            .as_ref()
            .is_some_and(|m| m.has_mismatched_patch(Some(retrieval_id)));
        if mismatched {
            self.sandboxes.git_patch_seq = self.sandboxes.git_patch_seq.wrapping_add(1);
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.invalidate_patches();
                modal.error = Some(
                    "The diff preview belonged to an earlier retrieval. Reloading the latest retrieval diff for review."
                        .into(),
                );
            }
            self.sandbox_git_load_active_diff();
            return false;
        }
        true
    }

    /// Open deliberate confirmation for importing captured commits into the host's
    /// assigned branch (`POST .../import`). Never imports automatically.
    pub fn sandbox_git_begin_import(&mut self) {
        let Some((sandbox_id, host)) = self
            .sandboxes
            .git_modal
            .as_ref()
            .map(|m| (m.sandbox_id.clone(), m.host.clone()))
        else {
            return;
        };
        let Some(status) = self.sandboxes.git_statuses.get(&sandbox_id).cloned() else {
            return;
        };
        if status.sandbox_id != sandbox_id || status.host != host {
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.error = Some(
                    "Git status does not match this sandbox host. Refresh Git status and try again."
                        .into(),
                );
            }
            return;
        }
        if !status.import_preflight.allowed {
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.error = status
                    .import_preflight
                    .reason
                    .or_else(|| Some("Import is not currently available.".into()));
            }
            return;
        }
        let (Some(retrieval_id), Some(expected_commit)) = (
            status.latest_retrieval_id.filter(|id| !id.trim().is_empty()),
            status.retrieved_head,
        ) else {
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.error = Some("Retrieve commits from the sandbox before importing.".into());
            }
            return;
        };
        if !self.verify_modal_preview_matches_retrieval(&retrieval_id) {
            return;
        }
        if let Some(modal) = self.sandboxes.git_modal.as_mut() {
            modal.error = None;
            modal.notice = None;
            modal.confirm_step = Some(GitConfirmStep::Import {
                retrieval_id,
                expected_commit,
                host_name: status.host_name,
                repo_path: status.repo_path,
                branch: status.assigned_branch,
                commit_count: status.commit_count,
                dirty_preserved: status.has_dirty_patch,
            });
        }
    }

    /// Open deliberate confirmation for pushing the reviewed commit to project
    /// `origin` (`POST .../push`), bound to `status.target_fingerprint`.
    pub fn sandbox_git_begin_push(&mut self) {
        let Some((sandbox_id, host)) = self
            .sandboxes
            .git_modal
            .as_ref()
            .map(|m| (m.sandbox_id.clone(), m.host.clone()))
        else {
            return;
        };
        let Some(status) = self.sandboxes.git_statuses.get(&sandbox_id).cloned() else {
            return;
        };
        if status.sandbox_id != sandbox_id || status.host != host {
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.error = Some(
                    "Git status does not match this sandbox host. Refresh Git status and try again."
                        .into(),
                );
            }
            return;
        }
        if !status.push_preflight.allowed {
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.error = status
                    .push_preflight
                    .reason
                    .or_else(|| Some("Push is not currently available.".into()));
            }
            return;
        }
        let (Some(retrieval_id), Some(expected_commit), Some(expected_target_fingerprint)) = (
            status.latest_retrieval_id.filter(|id| !id.trim().is_empty()),
            status
                .retrieved_head
                .filter(|head| status.imported_commit.as_deref() == Some(head.as_str())),
            status.target_fingerprint.filter(|fp| !fp.trim().is_empty()),
        ) else {
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.error = Some(
                    "Target remote fingerprint or imported commit for the latest retrieval is unavailable. Refresh Git status and try again."
                        .into(),
                );
            }
            return;
        };
        if !self.verify_modal_preview_matches_retrieval(&retrieval_id) {
            return;
        }
        let origin_target =
            status.origin_push_url.or(status.origin_url).unwrap_or_else(|| "origin".into());
        if let Some(modal) = self.sandboxes.git_modal.as_mut() {
            modal.error = None;
            modal.notice = None;
            modal.confirm_step = Some(GitConfirmStep::Push {
                retrieval_id,
                expected_commit,
                expected_target_fingerprint,
                host_name: status.host_name,
                repo_path: status.repo_path,
                origin_target,
                branch: status.assigned_branch,
                dirty_preserved: status.has_dirty_patch,
            });
        }
    }

    /// Open the editable PR form & deliberate confirmation (`POST .../pr`),
    /// prefilling review-only defaults from an undismissed agent publish request
    /// when present, and binding to `status.target_fingerprint`.
    pub fn sandbox_git_begin_pr(&mut self) {
        let Some((sandbox_id, host)) = self
            .sandboxes
            .git_modal
            .as_ref()
            .map(|m| (m.sandbox_id.clone(), m.host.clone()))
        else {
            return;
        };
        let Some(status) = self.sandboxes.git_statuses.get(&sandbox_id).cloned() else {
            return;
        };
        if status.sandbox_id != sandbox_id || status.host != host {
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.error = Some(
                    "Git status does not match this sandbox host. Refresh Git status and try again."
                        .into(),
                );
            }
            return;
        }
        if !status.open_pr_preflight.allowed {
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.error =
                    status.open_pr_preflight.reason.or(status.pr_unavailable_reason).or_else(
                        || Some("Creating a pull request is not currently available.".into()),
                    );
            }
            return;
        }
        let (Some(retrieval_id), Some(expected_commit), Some(expected_target_fingerprint)) = (
            status.latest_retrieval_id.filter(|id| !id.trim().is_empty()),
            status
                .retrieved_head
                .filter(|head| status.pushed_commit.as_deref() == Some(head.as_str())),
            status.target_fingerprint.filter(|fp| !fp.trim().is_empty()),
        ) else {
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.error = Some(
                    "Target destination fingerprint or pushed commit for the latest retrieval is unavailable. Refresh Git status and try again."
                        .into(),
                );
            }
            return;
        };
        if !self.verify_modal_preview_matches_retrieval(&retrieval_id) {
            return;
        }
        let req = status.publish_request.as_ref().filter(|r| !r.dismissed);
        let default_title = req
            .and_then(|r| r.title.clone())
            .filter(|t| !t.trim().is_empty())
            .or_else(|| status.commits.first().map(|c| c.subject.clone()))
            .unwrap_or_default();
        let default_body = req
            .and_then(|r| r.body.clone())
            .or_else(|| req.and_then(|r| r.summary.clone()))
            .unwrap_or_default();
        let default_base = req
            .and_then(|r| r.base_branch.clone())
            .filter(|b| !b.trim().is_empty())
            .or(status.default_base_branch)
            .or_else(|| status.base_branch_candidates.first().cloned())
            .unwrap_or_else(|| "main".into());
        let draft = req.is_some_and(|r| r.draft);
        let prefilled_from_request = req.is_some();
        let request_head_mismatch = req.is_some_and(|r| !r.matches_retrieval_head);
        let repo_target = status
            .pr_repo_slug
            .or(status.origin_push_url)
            .or(status.origin_url)
            .unwrap_or_else(|| status.repo_path.clone());
        let cli_name = status
            .pr_cli
            .unwrap_or_else(|| git_provider_label(status.pr_provider).to_owned());

        if let Some(modal) = self.sandboxes.git_modal.as_mut() {
            modal.error = None;
            modal.notice = None;
            modal.confirm_step = Some(GitConfirmStep::OpenPr {
                retrieval_id,
                expected_commit,
                expected_target_fingerprint,
                host_name: status.host_name,
                repo_path: status.repo_path,
                provider: status.pr_provider,
                cli_name,
                repo_target,
                head_branch: status.assigned_branch,
                base_branch: Box::new(TextEdit::new(default_base)),
                title: Box::new(TextEdit::new(default_title)),
                body: Box::new(TextEdit::new(default_body)),
                draft,
                prefilled_from_request,
                request_head_mismatch,
                dirty_preserved: status.has_dirty_patch,
            });
        }
    }

    pub fn sandbox_git_cancel_confirm(&mut self) {
        if let Some(modal) = self.sandboxes.git_modal.as_mut()
            && modal.busy.is_none()
        {
            modal.confirm_step = None;
            modal.error = None;
        }
    }

    pub fn sandbox_git_pick_base_branch(&mut self, branch: &str) {
        if let Some(modal) = self.sandboxes.git_modal.as_mut()
            && let Some(GitConfirmStep::OpenPr { base_branch, .. }) = modal.confirm_step.as_mut()
        {
            **base_branch = TextEdit::new(branch);
        }
    }

    pub fn sandbox_git_toggle_pr_draft(&mut self) {
        if let Some(modal) = self.sandboxes.git_modal.as_mut()
            && let Some(GitConfirmStep::OpenPr { draft, .. }) = modal.confirm_step.as_mut()
        {
            *draft = !*draft;
        }
    }

    /// Detect if live host status drifted away from the confirmation snapshot
    /// (host, repo/destination fingerprint, branch, commit SHA, retrieval ID,
    /// preview retrieval ID, or preflight changed since review).
    pub fn sandbox_git_confirm_drift_error(&self) -> Option<String> {
        let modal = self.sandboxes.git_modal.as_ref()?;
        let step = modal.confirm_step.as_ref()?;
        let status = self.sandboxes.git_statuses.get(&modal.sandbox_id)?;
        if status.sandbox_id != modal.sandbox_id || status.host != modal.host {
            return Some(
                "Git status no longer matches this sandbox host. Go back and refresh before confirming."
                    .into(),
            );
        }
        match step {
            GitConfirmStep::Import {
                retrieval_id,
                expected_commit,
                host_name,
                repo_path,
                branch,
                ..
            } => {
                if status.host_name != *host_name
                    || status.repo_path != *repo_path
                    || status.assigned_branch != *branch
                {
                    return Some(
                        "The host repository or assigned branch changed since review. Go back and re-verify before importing."
                            .into(),
                    );
                }
                if status.latest_retrieval_id.as_deref() != Some(retrieval_id.as_str())
                    || status.retrieved_head.as_deref() != Some(expected_commit.as_str())
                    || modal.has_mismatched_patch(Some(retrieval_id.as_str()))
                {
                    return Some(
                        "A newer retrieval arrived since you opened confirmation. Go back and review before importing."
                            .into(),
                    );
                }
                if !status.import_preflight.allowed {
                    return Some(status.import_preflight.reason.clone().unwrap_or_else(|| {
                        "Import is no longer available on this host. Go back and review.".into()
                    }));
                }
            }
            GitConfirmStep::Push {
                retrieval_id,
                expected_commit,
                expected_target_fingerprint,
                host_name,
                branch,
                ..
            } => {
                if status.host_name != *host_name
                    || status.assigned_branch != *branch
                    || status.target_fingerprint.as_deref()
                        != Some(expected_target_fingerprint.as_str())
                {
                    return Some(
                        "The host repository or origin destination changed since review. Go back and re-verify before pushing."
                            .into(),
                    );
                }
                if status.latest_retrieval_id.as_deref() != Some(retrieval_id.as_str())
                    || status.retrieved_head.as_deref() != Some(expected_commit.as_str())
                    || status.imported_commit.as_deref() != Some(expected_commit.as_str())
                    || modal.has_mismatched_patch(Some(retrieval_id.as_str()))
                {
                    return Some(
                        "The reviewed retrieval or commit changed since confirmation opened. Go back and review before pushing."
                            .into(),
                    );
                }
                if !status.push_preflight.allowed {
                    return Some(status.push_preflight.reason.clone().unwrap_or_else(|| {
                        "Push is no longer available on this host. Go back and review.".into()
                    }));
                }
            }
            GitConfirmStep::OpenPr {
                retrieval_id,
                expected_commit,
                expected_target_fingerprint,
                host_name,
                head_branch,
                ..
            } => {
                if status.host_name != *host_name
                    || status.assigned_branch != *head_branch
                    || status.target_fingerprint.as_deref()
                        != Some(expected_target_fingerprint.as_str())
                {
                    return Some(
                        "The host repository or PR destination changed since review. Go back and re-verify before creating a PR."
                            .into(),
                    );
                }
                if status.latest_retrieval_id.as_deref() != Some(retrieval_id.as_str())
                    || status.retrieved_head.as_deref() != Some(expected_commit.as_str())
                    || status.pushed_commit.as_deref() != Some(expected_commit.as_str())
                    || modal.has_mismatched_patch(Some(retrieval_id.as_str()))
                {
                    return Some(
                        "The reviewed retrieval or pushed commit changed since confirmation opened. Go back and review before creating a PR."
                            .into(),
                    );
                }
                if !status.open_pr_preflight.allowed {
                    return Some(
                        status
                            .open_pr_preflight
                            .reason
                            .clone()
                            .or_else(|| status.pr_unavailable_reason.clone())
                            .unwrap_or_else(|| {
                                "Creating a pull request is no longer available on this host. Go back and review."
                                    .into()
                            }),
                    );
                }
            }
        }
        None
    }

    /// Execute the deliberately confirmed Git action (`Import`, `Push`, or `OpenPr`).
    pub fn sandbox_git_submit_confirm(&mut self) {
        if let Some(drift) = self.sandbox_git_confirm_drift_error() {
            if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                modal.error = Some(drift);
            }
            return;
        }
        let Some((sandbox_id, host, step)) = self.sandboxes.git_modal.as_ref().and_then(|m| {
            if m.busy.is_some() {
                return None;
            }
            Some((m.sandbox_id.clone(), m.host.clone(), m.confirm_step.clone()?))
        }) else {
            return;
        };

        match step {
            GitConfirmStep::Import {
                retrieval_id,
                expected_commit,
                branch,
                ..
            } => {
                if self.conn == ConnState::Demo {
                    if let Some(status) = self.sandboxes.git_statuses.get_mut(&sandbox_id) {
                        status.local_branch_head = Some(expected_commit.clone());
                        status.imported_commit = Some(expected_commit.clone());
                        status.imported_retrieval_id = Some(retrieval_id);
                        status.imported_at = Some("2026-12-23T20:05:00Z".into());
                        status.import_preflight = SandboxGitActionPreflight {
                            allowed: false,
                            reason: Some("Latest retrieved commits are already imported.".into()),
                        };
                        status.push_preflight = SandboxGitActionPreflight {
                            allowed: true,
                            reason: None,
                        };
                        let updated = status.clone();
                        self.adopt_sandbox_git_status(updated);
                    }
                    if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                        modal.confirm_step = None;
                        modal.notice = Some(format!(
                            "Imported {} into {branch} (working tree untouched).",
                            short_sha(&expected_commit)
                        ));
                    }
                    return;
                }
                let Some(net) = self.net.clone() else { return };
                if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                    modal.busy = Some(GitActionKind::Import);
                    modal.error = None;
                }
                let payload = ImportSandboxCommits {
                    confirm: true,
                    expected_commit,
                };
                let suffix = format!("/retrievals/{}/import", url_encode_component(&retrieval_id));
                net.send(NetCommand::HttpPost {
                    id: format!("sandbox:git_import:{sandbox_id}"),
                    path: sandbox_action_path(&sandbox_id, &suffix, host.as_deref()),
                    body: serde_json::to_value(&payload).ok(),
                });
            }
            GitConfirmStep::Push {
                retrieval_id,
                expected_commit,
                expected_target_fingerprint,
                branch,
                ..
            } => {
                if self.conn == ConnState::Demo {
                    if let Some(status) = self.sandboxes.git_statuses.get_mut(&sandbox_id) {
                        status.pushed_commit = Some(expected_commit.clone());
                        status.pushed_retrieval_id = Some(retrieval_id);
                        status.pushed_at = Some("2026-12-23T20:06:00Z".into());
                        status.push_preflight = SandboxGitActionPreflight {
                            allowed: false,
                            reason: Some("This commit is already pushed to origin.".into()),
                        };
                        status.open_pr_preflight = SandboxGitActionPreflight {
                            allowed: true,
                            reason: None,
                        };
                        let updated = status.clone();
                        self.adopt_sandbox_git_status(updated);
                    }
                    if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                        modal.confirm_step = None;
                        modal.notice = Some(format!(
                            "Pushed {} to origin/{branch}.",
                            short_sha(&expected_commit)
                        ));
                    }
                    return;
                }
                let Some(net) = self.net.clone() else { return };
                if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                    modal.busy = Some(GitActionKind::Push);
                    modal.error = None;
                }
                let payload = PushSandboxBranch {
                    confirm: true,
                    expected_commit,
                    branch,
                    expected_target_fingerprint,
                };
                let suffix = format!("/retrievals/{}/push", url_encode_component(&retrieval_id));
                net.send(NetCommand::HttpPost {
                    id: format!("sandbox:git_push:{sandbox_id}"),
                    path: sandbox_action_path(&sandbox_id, &suffix, host.as_deref()),
                    body: serde_json::to_value(&payload).ok(),
                });
            }
            GitConfirmStep::OpenPr {
                retrieval_id,
                expected_commit,
                expected_target_fingerprint,
                provider,
                head_branch,
                base_branch,
                title,
                body,
                draft,
                ..
            } => {
                let title = title.text.trim().to_owned();
                let base_branch = base_branch.text.trim().to_owned();
                let body = body.text.trim().to_owned();
                if title.is_empty() {
                    if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                        modal.error = Some("Enter a pull request title.".into());
                    }
                    return;
                }
                if base_branch.is_empty() {
                    if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                        modal.error = Some("Enter a base branch.".into());
                    }
                    return;
                }
                if self.conn == ConnState::Demo {
                    let pr = SandboxGitPullRequest {
                        provider,
                        url: "https://github.com/example/patterm-desktop/pull/42".into(),
                        number: Some("42".into()),
                        title,
                        base_branch,
                        head_branch,
                        commit_sha: expected_commit,
                        draft,
                        opened_at: "2026-12-23T20:08:00Z".into(),
                        reference_id: Some("ref_demo_pr_42".into()),
                    };
                    if let Some(status) = self.sandboxes.git_statuses.get_mut(&sandbox_id) {
                        status.pull_request = Some(pr.clone());
                        status.open_pr_preflight = SandboxGitActionPreflight {
                            allowed: false,
                            reason: Some("A pull request is already open for this branch.".into()),
                        };
                        let updated = status.clone();
                        self.adopt_sandbox_git_status(updated);
                    }
                    if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                        modal.confirm_step = None;
                        modal.notice = Some(format!("Created pull request: {}", pr.url));
                    }
                    return;
                }
                let Some(net) = self.net.clone() else { return };
                if let Some(modal) = self.sandboxes.git_modal.as_mut() {
                    modal.busy = Some(GitActionKind::OpenPr);
                    modal.error = None;
                }
                let payload = OpenSandboxPullRequest {
                    confirm: true,
                    expected_commit,
                    head_branch,
                    base_branch,
                    title,
                    body,
                    draft,
                    expected_target_fingerprint,
                };
                let suffix = format!("/retrievals/{}/pr", url_encode_component(&retrieval_id));
                net.send(NetCommand::HttpPost {
                    id: format!("sandbox:git_pr:{sandbox_id}"),
                    path: sandbox_action_path(&sandbox_id, &suffix, host.as_deref()),
                    body: serde_json::to_value(&payload).ok(),
                });
            }
        }
    }

    /// Dismiss an agent's review-only `.patterm/git-publish-request.json` suggestion.
    pub fn sandbox_git_dismiss_publish_request(&mut self, sandbox_id: &str) {
        let retrieval_id = self
            .sandboxes
            .git_statuses
            .get(sandbox_id)
            .and_then(|s| s.publish_request.as_ref().map(|r| r.retrieval_id.clone()))
            .or_else(|| {
                self.sandboxes
                    .workspaces
                    .get(sandbox_id)
                    .and_then(|w| w.last_retrieval.as_ref().map(|r| r.id.clone()))
            });
        let Some(retrieval_id) = retrieval_id else {
            return;
        };
        if self.conn == ConnState::Demo {
            if let Some(status) = self.sandboxes.git_statuses.get_mut(sandbox_id) {
                if let Some(req) = status.publish_request.as_mut() {
                    req.dismissed = true;
                }
                let updated = status.clone();
                self.adopt_sandbox_git_status(updated);
            }
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let host = self.sandbox_host_for_id(sandbox_id);
        if let Some(modal) = self.sandboxes.git_modal.as_mut()
            && modal.sandbox_id == sandbox_id
        {
            modal.busy = Some(GitActionKind::DismissRequest);
            modal.error = None;
        }
        let suffix = format!(
            "/retrievals/{}/publish-request/dismiss",
            url_encode_component(&retrieval_id)
        );
        net.send(NetCommand::HttpPost {
            id: format!("sandbox:git_dismiss:{sandbox_id}"),
            path: sandbox_action_path(sandbox_id, &suffix, host.as_deref()),
            body: None,
        });
    }

    /// Update cached `SandboxGitStatus` and mirror summary fields (`assigned_branch`,
    /// `imported_commit`, `pushed_commit`, `pr_url`, `has_publish_request`) onto
    /// cached workspaces and session summaries. Also invalidates any cached or
    /// in-flight diff previews when `latest_retrieval_id` changes so an older
    /// retrieval's diff can never display under a newer retrieval's status.
    pub(crate) fn adopt_sandbox_git_status(&mut self, status: SandboxGitStatus) {
        let sandbox_id = status.sandbox_id.clone();
        let prev_ret = self
            .sandboxes
            .git_statuses
            .get(&sandbox_id)
            .and_then(|s| s.latest_retrieval_id.clone());
        let next_ret = status.latest_retrieval_id.clone();
        let retrieval_changed = prev_ret != next_ret;
        let has_req = status.publish_request.as_ref().is_some_and(|r| !r.dismissed);
        let pr_url = status.pull_request.as_ref().map(|pr| pr.url.clone());

        if let Some(ws) = self.sandboxes.workspaces.get_mut(&sandbox_id) {
            ws.assigned_branch = Some(status.assigned_branch.clone());
            ws.imported_commit = status.imported_commit.clone();
            ws.pushed_commit = status.pushed_commit.clone();
            ws.pr_url = pr_url.clone();
            ws.has_publish_request = Some(has_req);
        }
        if let Some(ws) = self.conversation.sandbox.as_deref_mut().filter(|w| w.id == sandbox_id) {
            ws.assigned_branch = Some(status.assigned_branch.clone());
            ws.imported_commit = status.imported_commit.clone();
            ws.pushed_commit = status.pushed_commit.clone();
            ws.pr_url = pr_url.clone();
            ws.has_publish_request = Some(has_req);
        }
        for sess in &mut self.sessions {
            if let Some(sb) = sess.sandbox.as_mut().filter(|sb| sb.sandbox_id == sandbox_id) {
                sb.assigned_branch = Some(status.assigned_branch.clone());
                sb.imported_commit = status.imported_commit.clone();
                sb.pushed_commit = status.pushed_commit.clone();
                sb.pr_url = pr_url.clone();
                sb.has_publish_request = Some(has_req);
            }
        }
        if let Some(list) = self.settings.sandboxes.sandboxes.as_mut()
            && let Some(ws) = list.iter_mut().find(|w| w.id == sandbox_id)
        {
            ws.assigned_branch = Some(status.assigned_branch.clone());
            ws.imported_commit = status.imported_commit.clone();
            ws.pushed_commit = status.pushed_commit.clone();
            ws.pr_url = pr_url;
            ws.has_publish_request = Some(has_req);
        }
        self.sandboxes.git_statuses.insert(sandbox_id.clone(), status);

        if let Some(modal) =
            self.sandboxes.git_modal.as_mut().filter(|m| m.sandbox_id == sandbox_id)
        {
            if retrieval_changed || modal.has_mismatched_patch(next_ret.as_deref()) {
                self.sandboxes.git_patch_seq = self.sandboxes.git_patch_seq.wrapping_add(1);
                modal.invalidate_patches();
            }
            self.sandbox_git_load_active_diff();
        }
    }

    fn sandbox_identity_for_git(&self, sandbox_id: &str) -> (String, Option<String>) {
        if let Some(ws) = self
            .sandboxes
            .workspaces
            .get(sandbox_id)
            .or_else(|| self.conversation.sandbox.as_deref().filter(|w| w.id == sandbox_id))
            .or_else(|| {
                self.settings
                    .sandboxes
                    .sandboxes
                    .as_ref()
                    .and_then(|list| list.iter().find(|w| w.id == sandbox_id))
            })
        {
            return (ws.sprite_name.clone(), ws.host.clone());
        }
        if let Some(sess) = self
            .sessions
            .iter()
            .find(|s| s.sandbox.as_ref().is_some_and(|sb| sb.sandbox_id == sandbox_id))
        {
            return (
                sess.sandbox
                    .as_ref()
                    .map(|sb| sb.sprite_name.clone())
                    .unwrap_or_else(|| sandbox_id.to_owned()),
                sess.host.clone(),
            );
        }
        (sandbox_id.to_owned(), None)
    }

    /// Handle replies for `sandbox:git_*` HTTP requests. Returns `true` if handled.
    pub(crate) fn on_sandbox_git_reply(
        &mut self,
        rest: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) -> bool {
        if let Some(tail) = rest.strip_prefix("git_status:") {
            let Some((seq_str, sandbox_id)) = tail.split_once(':') else {
                return true;
            };
            let seq = seq_str.parse::<u64>().ok();
            if seq.is_none() || self.sandboxes.git_status_seq.get(sandbox_id).copied() != seq {
                return true;
            }
            self.sandboxes.git_loading.remove(sandbox_id);
            if ok
                && let Some(status) =
                    result.and_then(|v| serde_json::from_value::<SandboxGitStatus>(v).ok())
            {
                if status.sandbox_id != sandbox_id {
                    let err = "Server returned Git status for a different sandbox.".to_owned();
                    self.sandboxes.git_errors.insert(sandbox_id.to_owned(), err.clone());
                    if let Some(modal) = self.sandboxes.git_modal.as_mut()
                        && modal.sandbox_id == sandbox_id
                    {
                        modal.error = Some(err);
                    }
                    return true;
                }
                self.sandboxes.git_errors.remove(sandbox_id);
                self.adopt_sandbox_git_status(status);
            } else {
                let err =
                    error.unwrap_or_else(|| "Could not load Git status for this sandbox.".into());
                self.sandboxes.git_errors.insert(sandbox_id.to_owned(), err.clone());
                if let Some(modal) = self.sandboxes.git_modal.as_mut()
                    && modal.sandbox_id == sandbox_id
                {
                    modal.error = Some(err);
                }
            }
            return true;
        }

        if let Some(tail) = rest.strip_prefix("git_commits_patch:") {
            let Some((seq_str, sandbox_id)) = tail.split_once(':') else {
                return true;
            };
            let Some(seq) = seq_str.parse::<u64>().ok() else {
                return true;
            };
            let expected_ret = self
                .sandboxes
                .git_statuses
                .get(sandbox_id)
                .and_then(|st| st.latest_retrieval_id.clone());
            let mut should_reload = false;
            if let Some(modal) = self.sandboxes.git_modal.as_mut()
                && modal.sandbox_id == sandbox_id
                && modal.committed_patch_seq == Some(seq)
            {
                modal.committed_patch_loading = false;
                modal.committed_patch_seq = None;
                if ok
                    && let Some(patch) =
                        result.and_then(|v| serde_json::from_value::<SandboxPatch>(v).ok())
                {
                    if expected_ret.as_deref() == Some(patch.retrieval_id.as_str()) {
                        modal.committed_patch = Some(patch.patch);
                        modal.committed_patch_retrieval_id = Some(patch.retrieval_id);
                        modal.committed_patch_truncated = patch.truncated;
                        modal.committed_patch_error = None;
                    } else {
                        // Returned retrieval ID does not match the current status's latest
                        // retrieval (e.g. stale retrieval A or mismatched host); drop it.
                        modal.committed_patch = None;
                        modal.committed_patch_retrieval_id = None;
                        modal.committed_patch_truncated = false;
                        should_reload = expected_ret.is_some();
                    }
                } else {
                    modal.committed_patch_error = Some(
                        error.unwrap_or_else(|| "Could not load committed diff preview.".into()),
                    );
                }
            }
            if should_reload {
                self.sandbox_git_load_active_diff();
            }
            return true;
        }

        if let Some(tail) = rest.strip_prefix("git_dirty_patch:") {
            let Some((seq_str, sandbox_id)) = tail.split_once(':') else {
                return true;
            };
            let Some(seq) = seq_str.parse::<u64>().ok() else {
                return true;
            };
            let expected_ret = self
                .sandboxes
                .git_statuses
                .get(sandbox_id)
                .and_then(|st| st.latest_retrieval_id.clone());
            let mut should_reload = false;
            if let Some(modal) = self.sandboxes.git_modal.as_mut()
                && modal.sandbox_id == sandbox_id
                && modal.dirty_patch_seq == Some(seq)
            {
                modal.dirty_patch_loading = false;
                modal.dirty_patch_seq = None;
                if ok
                    && let Some(patch) =
                        result.and_then(|v| serde_json::from_value::<SandboxPatch>(v).ok())
                {
                    if expected_ret.as_deref() == Some(patch.retrieval_id.as_str()) {
                        modal.dirty_patch = Some(patch.patch);
                        modal.dirty_patch_retrieval_id = Some(patch.retrieval_id);
                        modal.dirty_patch_truncated = patch.truncated;
                        modal.dirty_patch_error = None;
                    } else {
                        modal.dirty_patch = None;
                        modal.dirty_patch_retrieval_id = None;
                        modal.dirty_patch_truncated = false;
                        should_reload = expected_ret.is_some();
                    }
                } else {
                    modal.dirty_patch_error = Some(
                        error.unwrap_or_else(|| "Could not load uncommitted patch preview.".into()),
                    );
                }
            }
            if should_reload {
                self.sandbox_git_load_active_diff();
            }
            return true;
        }

        if let Some(sandbox_id) = rest.strip_prefix("git_import:") {
            if let Some(modal) = self.sandboxes.git_modal.as_mut()
                && modal.sandbox_id == sandbox_id
            {
                modal.busy = None;
            }
            if ok
                && let Some(res) =
                    result.and_then(|v| serde_json::from_value::<SandboxGitImportResult>(v).ok())
                && res.status.sandbox_id == sandbox_id
            {
                let note = format!(
                    "Imported {} commit(s) ({}) into {}{}.",
                    res.commit_count,
                    short_sha(&res.imported_commit),
                    res.branch,
                    if res.dirty_patch_preserved {
                        "; uncommitted patch kept separate"
                    } else {
                        ""
                    }
                );
                self.supersede_git_status(sandbox_id);
                self.adopt_sandbox_git_status(res.status);
                if let Some(modal) = self.sandboxes.git_modal.as_mut()
                    && modal.sandbox_id == sandbox_id
                {
                    modal.confirm_step = None;
                    modal.error = None;
                    modal.notice = Some(note.clone());
                }
                self.shell.feedback = Some((super::shell::Feedback::Notice(note), None));
                self.request_workbench_sync(false);
            } else {
                let err = error.unwrap_or_else(|| "Could not import sandbox commits.".into());
                if let Some(modal) = self.sandboxes.git_modal.as_mut()
                    && modal.sandbox_id == sandbox_id
                {
                    modal.error = Some(err);
                }
                let host = self.sandbox_host_for_id(sandbox_id);
                self.sandbox_git_fetch(sandbox_id, host.as_deref());
            }
            return true;
        }

        if let Some(sandbox_id) = rest.strip_prefix("git_push:") {
            if let Some(modal) = self.sandboxes.git_modal.as_mut()
                && modal.sandbox_id == sandbox_id
            {
                modal.busy = None;
            }
            if ok
                && let Some(res) =
                    result.and_then(|v| serde_json::from_value::<SandboxGitPushResult>(v).ok())
                && res.status.sandbox_id == sandbox_id
            {
                let note = format!(
                    "Pushed {} to {}/{}.",
                    short_sha(&res.pushed_commit),
                    res.remote,
                    res.branch
                );
                self.supersede_git_status(sandbox_id);
                self.adopt_sandbox_git_status(res.status);
                if let Some(modal) = self.sandboxes.git_modal.as_mut()
                    && modal.sandbox_id == sandbox_id
                {
                    modal.confirm_step = None;
                    modal.error = None;
                    modal.notice = Some(note.clone());
                }
                self.shell.feedback = Some((super::shell::Feedback::Notice(note), None));
                self.request_workbench_sync(false);
            } else {
                let err = error.unwrap_or_else(|| "Could not push branch to origin.".into());
                if let Some(modal) = self.sandboxes.git_modal.as_mut()
                    && modal.sandbox_id == sandbox_id
                {
                    modal.error = Some(err);
                }
                let host = self.sandbox_host_for_id(sandbox_id);
                self.sandbox_git_fetch(sandbox_id, host.as_deref());
            }
            return true;
        }

        if let Some(sandbox_id) = rest.strip_prefix("git_pr:") {
            if let Some(modal) = self.sandboxes.git_modal.as_mut()
                && modal.sandbox_id == sandbox_id
            {
                modal.busy = None;
            }
            if ok
                && let Some(res) =
                    result.and_then(|v| serde_json::from_value::<SandboxGitPrResult>(v).ok())
                && res.status.sandbox_id == sandbox_id
            {
                let note = format!("Created pull request: {}", res.pull_request.url);
                self.supersede_git_status(sandbox_id);
                self.adopt_sandbox_git_status(res.status);
                if let Some(modal) = self.sandboxes.git_modal.as_mut()
                    && modal.sandbox_id == sandbox_id
                {
                    modal.confirm_step = None;
                    modal.error = None;
                    modal.notice = Some(note.clone());
                }
                self.shell.feedback = Some((super::shell::Feedback::Notice(note), None));
                self.request_workbench_sync(false);
            } else {
                let err = error.unwrap_or_else(|| "Could not create pull request.".into());
                if let Some(modal) = self.sandboxes.git_modal.as_mut()
                    && modal.sandbox_id == sandbox_id
                {
                    modal.error = Some(err);
                }
                let host = self.sandbox_host_for_id(sandbox_id);
                self.sandbox_git_fetch(sandbox_id, host.as_deref());
            }
            return true;
        }

        if let Some(sandbox_id) = rest.strip_prefix("git_dismiss:") {
            if let Some(modal) = self.sandboxes.git_modal.as_mut()
                && modal.sandbox_id == sandbox_id
            {
                modal.busy = None;
            }
            if ok
                && let Some(status) =
                    result.and_then(|v| serde_json::from_value::<SandboxGitStatus>(v).ok())
                && status.sandbox_id == sandbox_id
            {
                self.supersede_git_status(sandbox_id);
                self.adopt_sandbox_git_status(status);
                if let Some(modal) = self.sandboxes.git_modal.as_mut()
                    && modal.sandbox_id == sandbox_id
                {
                    modal.notice = Some("Agent publish request dismissed.".into());
                }
            } else if let Some(modal) = self.sandboxes.git_modal.as_mut()
                && modal.sandbox_id == sandbox_id
            {
                modal.error =
                    Some(error.unwrap_or_else(|| "Could not dismiss publish request.".into()));
            }
            return true;
        }

        false
    }

    /// Supersede any older in-flight `GET /api/sandboxes/{id}/git` reply when an
    /// authoritative Git mutation reply (`import`, `push`, `pr`, `dismiss`)
    /// delivers a newer `SandboxGitStatus`, clearing `git_loading` so `Refresh`
    /// never stays disabled when the superseded GET reply is discarded.
    fn supersede_git_status(&mut self, sandbox_id: &str) {
        let seq = self.sandboxes.git_status_seq.entry(sandbox_id.to_owned()).or_insert(0);
        *seq = seq.wrapping_add(1);
        self.sandboxes.git_loading.remove(sandbox_id);
        self.sandboxes.git_errors.remove(sandbox_id);
    }
}
