//! Sandboxed agent workspaces (Sprites): per-host launch settings cache,
//! project/worktree source eligibility checks, immutable session placement
//! state, and workspace lifecycle actions (cancel, resume, retrieve changes,
//! patch viewer, and confirmed destroy).
//!
//! Existing sandbox workspaces remain inspectable and actionable even when the
//! host's Experimental › Sandboxes opt-in is disabled.

use std::collections::{HashMap, HashSet};

use patterm_protocol::Bounded;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::hosts::PeerLinkState;
use patterm_protocol::sandboxes::{
    DEFAULT_MAX_CONCURRENT_SANDBOXES, DestroySandbox, LaunchSandboxAgent, LaunchedSandboxAgent,
    MAX_CONCURRENT_SANDBOXES_LIMIT, MIN_CONCURRENT_SANDBOXES, PROVIDER_LABEL, SUPPORTED_HARNESSES,
    SandboxDestroyResult, SandboxEligibility, SandboxList, SandboxPatch, SandboxPhase,
    SandboxProvider, SandboxResumed, SandboxRetrievalResult, SandboxRetrievalSummary,
    SandboxSettings, SandboxSettingsView, SandboxSourceKind, SandboxState, SandboxWorkspace,
    SessionPlacement, SessionSandboxSummary,
};
use rune::TextEdit;
use serde_json::Value;

use super::hosts::on_host;
use super::types::SessionEntry;
use super::{AppState, ConnState, Tab, url_encode_component};
use crate::net::NetCommand;

/// In-flight lifecycle mutation on a sandbox workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxActionKind {
    Cancel,
    Resume,
    Retrieve,
    Destroy,
}

impl SandboxActionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cancel => "Cancelling…",
            Self::Resume => "Resuming…",
            Self::Retrieve => "Retrieving changes…",
            Self::Destroy => "Destroying…",
        }
    }
}

/// Open modal showing an explicit change retrieval's summary and patch preview.
#[derive(Clone, Debug)]
pub struct SandboxRetrievalModal {
    pub sandbox_id: String,
    pub sprite_name: String,
    pub host: Option<String>,
    pub retrieval: SandboxRetrievalSummary,
    pub patch: Option<String>,
    pub truncated: bool,
    pub loading_patch: bool,
    pub error: Option<String>,
}

/// Open modal requiring explicit confirmation before permanently destroying a sandbox.
#[derive(Clone, Debug)]
pub struct SandboxDestroyModal {
    pub sandbox_id: String,
    pub sprite_name: String,
    pub host: Option<String>,
    pub running: bool,
    pub confirm_input: TextEdit,
    pub busy: bool,
    pub error: Option<String>,
}

impl SandboxDestroyModal {
    pub fn confirmed(&self) -> bool {
        let typed = self.confirm_input.text.trim();
        !typed.is_empty() && (typed == self.sprite_name || typed == self.sandbox_id)
    }
}

/// Cached paired-host sandbox settings for the launcher.
#[derive(Default)]
struct RemoteSandboxSettings {
    bound_id: Option<String>,
    view: Option<SandboxSettingsView>,
    pending: bool,
    failed: bool,
}

/// Resolved sandbox view for the active conversation, merging full workspace
/// details (from `AgentConversation.sandbox` or `/api/sandboxes`) with the
/// workbench's `SessionSandboxSummary` so status is visible immediately.
#[derive(Clone, Debug)]
pub struct ActiveSandboxInfo {
    pub sandbox_id: String,
    pub provider_label: String,
    pub sprite_name: String,
    pub state: SandboxState,
    pub phase: SandboxPhase,
    pub status_message: Option<String>,
    pub error: Option<String>,
    pub source_kind: SandboxSourceKind,
    pub base_commit: Option<String>,
    pub remote_dir: Option<String>,
    pub source_path: Option<String>,
    pub can_resume: bool,
    pub can_retrieve: bool,
    pub can_cancel: bool,
    pub can_destroy: bool,
    pub cleanup_verified: bool,
    pub last_retrieval: Option<SandboxRetrievalSummary>,
    pub last_retrieved_at: Option<String>,
    pub assigned_branch: Option<String>,
    pub imported_commit: Option<String>,
    pub pushed_commit: Option<String>,
    pub pr_url: Option<String>,
    pub has_publish_request: bool,
    pub unsent_prompts: Vec<String>,
    pub unconfirmed_prompts: Vec<String>,
    pub host: Option<String>,
    pub full: Option<SandboxWorkspace>,
}

/// Top-level sandbox runtime state on [`AppState`].
pub struct SandboxesUiState {
    pub launch_placement: SessionPlacement,
    /// True once the user explicitly toggled Local vs New sandbox in the
    /// current launch target; false lets `effective_default_placement` drive.
    pub launch_placement_explicit: bool,
    /// This host's sandbox settings view, kept independent of Settings' host picker.
    pub local_settings: Option<SandboxSettingsView>,
    local_settings_pending: bool,
    local_settings_epoch: u32,
    /// Paired hosts' sandbox settings, fenced by epoch and bound host_id.
    remote_settings: HashMap<String, RemoteSandboxSettings>,
    remote_epoch: u32,

    /// Last requested `(target_project_id, host, worktree_id)` for source eligibility.
    pub eligibility_key: Option<(String, Option<String>, Option<String>)>,
    eligibility_seq: u64,
    pub eligibility_loading: bool,
    pub eligibility: Option<SandboxEligibility>,
    pub eligibility_error: Option<String>,

    /// Known sandbox workspaces keyed by `SandboxWorkspace::id` (host-qualified if paired).
    pub workspaces: HashMap<String, SandboxWorkspace>,
    /// In-flight `GET /api/sandboxes/{id}` requests (deduplicates process-exit refreshes).
    pub(crate) fetching_workspaces: HashSet<String>,
    /// In-flight lifecycle action per sandbox ID.
    pub pending_actions: HashMap<String, SandboxActionKind>,
    /// Last lifecycle action error per sandbox ID.
    pub action_errors: HashMap<String, String>,

    /// Open change-retrieval & patch viewer modal.
    pub retrieval_modal: Option<SandboxRetrievalModal>,
    /// Open confirmed-destroy modal.
    pub destroy_modal: Option<SandboxDestroyModal>,
    /// Open Git & Publish modal (assigned branch, commits vs dirty patch, import/push/PR).
    pub git_modal: Option<super::sandboxes_git::SandboxGitModal>,
    /// Cached host-validated `SandboxGitStatus` keyed by sandbox ID.
    pub git_statuses: HashMap<String, patterm_protocol::sandboxes::SandboxGitStatus>,
    /// In-flight `GET /api/sandboxes/{id}/git` requests.
    pub git_loading: HashSet<String>,
    /// Monotonic fetch sequence per sandbox ID to drop stale `git_status` replies.
    pub(crate) git_status_seq: HashMap<String, u64>,
    /// Last Git status fetch error keyed by sandbox ID.
    pub git_errors: HashMap<String, String>,
    /// Sequence counter for Git committed/dirty diff previews.
    pub(crate) git_patch_seq: u64,
    /// Whether the Ready sandbox details drawer/card is expanded in the conversation view.
    pub conv_details_open: bool,
    /// Pending patch fetch sequence to drop stale patch replies.
    pub(crate) patch_seq: u64,
    /// Standalone Sandboxes dashboard state (`Tab::Sandboxes`).
    pub dashboard: super::sandboxes_dashboard::SandboxDashboardState,
}

impl Default for SandboxesUiState {
    fn default() -> Self {
        Self::live()
    }
}

impl SandboxesUiState {
    /// Clean empty live state — zero demo fixtures.
    pub fn live() -> Self {
        Self {
            launch_placement: SessionPlacement::Local,
            launch_placement_explicit: false,
            local_settings: None,
            local_settings_pending: false,
            local_settings_epoch: 0,
            remote_settings: HashMap::new(),
            remote_epoch: 0,
            eligibility_key: None,
            eligibility_seq: 0,
            eligibility_loading: false,
            eligibility: None,
            eligibility_error: None,
            workspaces: HashMap::new(),
            fetching_workspaces: HashSet::new(),
            pending_actions: HashMap::new(),
            action_errors: HashMap::new(),
            retrieval_modal: None,
            destroy_modal: None,
            git_modal: None,
            git_statuses: HashMap::new(),
            git_loading: HashSet::new(),
            git_status_seq: HashMap::new(),
            git_errors: HashMap::new(),
            git_patch_seq: 0,
            conv_details_open: false,
            patch_seq: 0,
            dashboard: super::sandboxes_dashboard::SandboxDashboardState::live(),
        }
    }

    /// Demo state: Sandboxes opt-in starts off so existing demo local launch
    /// workflows stay identical, while one realistic existing sandbox workspace
    /// is available to inspect/manage offline.
    pub fn demo() -> Self {
        let mut st = Self::live();
        let demo_ws = demo_sandbox_workspace();
        let demo_git = super::sandboxes_git::demo_git_status();
        st.local_settings = Some(demo_settings_view(false, false, 1, 1));
        st.eligibility = Some(SandboxEligibility {
            eligible: true,
            source_kind: Some(SandboxSourceKind::GitBundle),
            base_commit: Some("a1b2c3d4e5f67890".into()),
            reason: None,
        });
        st.workspaces.insert(demo_ws.id.clone(), demo_ws);
        st.git_statuses.insert(demo_git.sandbox_id.clone(), demo_git);
        st.dashboard = super::sandboxes_dashboard::SandboxDashboardState::demo();
        if let Some(list) = st.dashboard.sandboxes.clone() {
            for ws in list {
                st.workspaces.insert(ws.id.clone(), ws);
            }
        }
        st
    }

    pub fn reset_for_live(&mut self) {
        *self = Self::live();
    }

    pub fn has_modal_open(&self) -> bool {
        self.retrieval_modal.is_some() || self.destroy_modal.is_some() || self.git_modal.is_some()
    }

    pub fn text_focused(&self) -> bool {
        self.destroy_modal.as_ref().is_some_and(|m| m.confirm_input.focused)
            || self
                .git_modal
                .as_ref()
                .is_some_and(super::sandboxes_git::SandboxGitModal::text_focused)
            || self.dashboard.text_focused()
    }

    pub fn reset_launch_choice(&mut self) {
        self.launch_placement = SessionPlacement::Local;
        self.launch_placement_explicit = false;
        self.clear_eligibility();
    }

    pub fn clear_eligibility(&mut self) {
        self.eligibility_key = None;
        self.eligibility_seq = self.eligibility_seq.wrapping_add(1);
        self.eligibility_loading = false;
        self.eligibility = None;
        self.eligibility_error = None;
    }

    pub fn upsert_workspace(&mut self, ws: SandboxWorkspace) {
        self.workspaces.insert(ws.id.clone(), ws);
    }
}

pub fn demo_settings_view(
    enabled: bool,
    token_configured: bool,
    active_count: u32,
    existing_count: u32,
) -> SandboxSettingsView {
    let settings = SandboxSettings {
        enabled,
        default_placement: SessionPlacement::Sandbox,
        max_concurrent: Bounded::new(DEFAULT_MAX_CONCURRENT_SANDBOXES),
    };
    let can_launch_new = enabled && token_configured;
    let effective_default_placement = if can_launch_new {
        settings.default_placement
    } else {
        SessionPlacement::Local
    };
    SandboxSettingsView {
        supported: true,
        unsupported_reason: None,
        settings,
        provider_label: PROVIDER_LABEL.into(),
        token_configured,
        token_readable: token_configured,
        token_updated_at: token_configured.then(|| "2026-12-23T18:00:00Z".into()),
        supported_harnesses: SUPPORTED_HARNESSES.to_vec(),
        default_max_concurrent: u32::from(DEFAULT_MAX_CONCURRENT_SANDBOXES),
        max_concurrent_min: u32::from(MIN_CONCURRENT_SANDBOXES),
        max_concurrent_max: u32::from(MAX_CONCURRENT_SANDBOXES_LIMIT),
        active_count,
        can_launch_new,
        effective_default_placement,
        existing_sandboxes_count: existing_count,
    }
}

pub fn demo_sandbox_workspace() -> SandboxWorkspace {
    SandboxWorkspace {
        id: "sandbox_demo_1".into(),
        project_id: "proj_patterm".into(),
        session_id: "sess_demo_sandbox".into(),
        process_id: "agent_demo_sandbox".into(),
        worktree_id: None,
        harness: HarnessId::Codex,
        provider: SandboxProvider::Sprites,
        provider_label: PROVIDER_LABEL.into(),
        sprite_name: "patterm-patterm-4821".into(),
        sprite_id: Some("spr_demo_4821".into()),
        state: SandboxState::Ready,
        phase: SandboxPhase::Ready,
        status_message: Some("Sandbox ready".into()),
        error: None,
        source_kind: SandboxSourceKind::GitBundle,
        source_path: "/srv/repos/patterm-desktop".into(),
        base_commit: Some("a1b2c3d4e5f67890".into()),
        remote_dir: "/workspace".into(),
        can_resume: true,
        can_retrieve: true,
        can_cancel: false,
        can_destroy: true,
        cleanup_verified: false,
        cleanup_verified_at: None,
        last_retrieval: Some(SandboxRetrievalSummary {
            id: "ret_demo_1".into(),
            sandbox_id: "sandbox_demo_1".into(),
            source_kind: SandboxSourceKind::GitBundle,
            retrieved_at: "2026-12-23T19:45:00Z".into(),
            remote_head: Some("f0e1d2c3b4a59687".into()),
            remote_branch: Some("main".into()),
            base_commit: Some("a1b2c3d4e5f67890".into()),
            changed_files: vec!["ui/crates/patterm-ui/src/views/settings.rs".into()],
            patch_path: Some("/var/lib/patterm/sandboxes/sandbox_demo_1/ret_demo_1.patch".into()),
            patch_bytes: 412,
            patch_sha256: Some("e3b0c44298fc1c14".into()),
            bundle_path: Some("/var/lib/patterm/sandboxes/sandbox_demo_1/ret_demo_1.bundle".into()),
            bundle_bytes: 1824,
            archive_path: None,
            archive_bytes: 0,
            archive_sha256: None,
            clean_apply_verified: Some(true),
            commit_count: Some(2),
            has_dirty_patch: Some(true),
            publish_request: super::sandboxes_git::demo_git_status().publish_request,
        }),
        created_at: "2026-12-23T19:10:00Z".into(),
        ready_at: Some("2026-12-23T19:10:28Z".into()),
        destroyed_at: None,
        updated_at: "2026-12-23T19:45:00Z".into(),
        host: None,
        assigned_branch: Some("patterm/sb-demo_1".into()),
        imported_commit: None,
        pushed_commit: None,
        pr_url: None,
        has_publish_request: Some(true),
        unsent_prompts: Vec::new(),
        unconfirmed_prompts: Vec::new(),
    }
}

/// Human-readable label for a [`SandboxState`].
pub fn sandbox_state_label(state: SandboxState) -> &'static str {
    match state {
        SandboxState::Provisioning => "Provisioning",
        SandboxState::Ready => "Ready",
        SandboxState::Cancelling => "Cancelling",
        SandboxState::Cancelled => "Cancelled",
        SandboxState::Destroying => "Destroying",
        SandboxState::Destroyed => "Destroyed",
        SandboxState::Failed => "Failed",
    }
}

/// Human-readable label for a [`SandboxPhase`].
pub fn sandbox_phase_label(phase: SandboxPhase) -> &'static str {
    match phase {
        SandboxPhase::Queued => "Queued",
        SandboxPhase::CreatingSprite => "Creating Sprite",
        SandboxPhase::Bootstrapping => "Bootstrapping environment",
        SandboxPhase::SyncingSource => "Syncing repository",
        SandboxPhase::StartingAgent => "Starting agent",
        SandboxPhase::Ready => "Ready",
        SandboxPhase::Cancelling => "Cancelling provisioning",
        SandboxPhase::Destroying => "Destroying Sprite",
        SandboxPhase::Destroyed => "Destroyed",
        SandboxPhase::Failed => "Failed",
        SandboxPhase::Cancelled => "Cancelled",
    }
}

/// Ordered provisioning steps for the progress indicator.
pub const PROVISIONING_STEPS: [(SandboxPhase, &str); 5] = [
    (SandboxPhase::Queued, "Queued"),
    (SandboxPhase::CreatingSprite, "Create Sprite"),
    (SandboxPhase::Bootstrapping, "Bootstrap"),
    (SandboxPhase::SyncingSource, "Sync source"),
    (SandboxPhase::StartingAgent, "Start agent"),
];

pub fn provisioning_step_index(phase: SandboxPhase) -> Option<usize> {
    PROVISIONING_STEPS.iter().position(|(p, _)| *p == phase)
}

pub fn source_kind_label(kind: SandboxSourceKind, base_commit: Option<&str>) -> String {
    match kind {
        SandboxSourceKind::Empty => "Empty folder".into(),
        SandboxSourceKind::GitBundle => match base_commit.and_then(|c| c.get(..7)) {
            Some(short) => format!("Committed Git ({short})"),
            None => "Committed Git".into(),
        },
    }
}

pub fn harness_supported_for_sandbox(
    settings: Option<&SandboxSettingsView>,
    harness: HarnessId,
) -> bool {
    match settings {
        Some(view) => view.supported_harnesses.contains(&harness),
        None => SUPPORTED_HARNESSES.contains(&harness),
    }
}

pub fn sandbox_summary_from_workspace(ws: &SandboxWorkspace) -> SessionSandboxSummary {
    SessionSandboxSummary {
        sandbox_id: ws.id.clone(),
        provider_label: ws.provider_label.clone(),
        sprite_name: ws.sprite_name.clone(),
        state: ws.state,
        phase: ws.phase,
        status_message: ws.status_message.clone(),
        error: ws.error.clone(),
        source_kind: ws.source_kind,
        base_commit: ws.base_commit.clone(),
        cleanup_verified: ws.cleanup_verified,
        last_retrieved_at: ws.last_retrieval.as_ref().map(|r| r.retrieved_at.clone()),
        updated_at: ws.updated_at.clone(),
        assigned_branch: ws.assigned_branch.clone(),
        imported_commit: ws.imported_commit.clone(),
        pushed_commit: ws.pushed_commit.clone(),
        pr_url: ws.pr_url.clone(),
        has_publish_request: ws.has_publish_request,
    }
}

pub(crate) fn sandbox_action_path(sandbox_id: &str, suffix: &str, host: Option<&str>) -> String {
    let base = format!("/api/sandboxes/{}{suffix}", url_encode_component(sandbox_id));
    // A host-qualified sandbox ID (`host:sandbox_...`) routes itself on the server;
    // avoid double-qualifying if it already carries the host prefix.
    match host {
        Some(h) if !sandbox_id.starts_with(&format!("{h}:")) => on_host(&base, Some(h)),
        _ => base,
    }
}

impl AppState {
    /// Sandbox settings for the given host (`None` = this host). Never falls back
    /// from a paired host to this host's settings.
    pub fn sandbox_settings_for_host(&self, host: Option<&str>) -> Option<&SandboxSettingsView> {
        match host {
            None => self.sandboxes.local_settings.as_ref(),
            Some(host) => {
                if !self.mention_host_allowed(host) {
                    return None;
                }
                let entry = self.sandboxes.remote_settings.get(host)?;
                if let Some(peer) = self
                    .settings
                    .hosts
                    .as_ref()
                    .and_then(|o| o.peers.iter().find(|p| p.name == host))
                    && entry.bound_id.as_ref().is_some_and(|bound| bound != &peer.host_id)
                {
                    return None;
                }
                entry.view.as_ref()
            }
        }
    }

    /// Sandbox settings for the currently selected launch target's host.
    pub fn launch_sandbox_settings(&self) -> Option<&SandboxSettingsView> {
        let host = self.launch_target_host();
        self.sandbox_settings_for_host(host.as_deref())
    }

    /// Whether any launch surface (NewConversation hero, New agent modal, or
    /// Command Palette) is currently open.
    fn launch_surface_open(&self) -> bool {
        self.tab == Tab::NewConversation || self.shell.new_agent_open || self.nav.palette.open
    }

    /// Pin an active `Sandbox` placement before settings are invalidated,
    /// refreshed, or disabled so an in-progress sandbox composition can never
    /// silently fall back to `Local` between composing and submission.
    pub(crate) fn latch_active_sandbox_launch(&mut self) {
        if self.launch_surface_open()
            && self.resolved_launch_placement() == SessionPlacement::Sandbox
        {
            self.sandboxes.launch_placement = SessionPlacement::Sandbox;
            self.sandboxes.launch_placement_explicit = true;
        }
    }

    /// Whether the launch surface should show the "Run on" (`Local` / `New sandbox`)
    /// selector: shown whenever the selected host supports sandboxes and has opted in
    /// (`settings.enabled == true`), OR while an explicit/latched `New sandbox` choice
    /// is active so the user can see the block reason and explicitly switch to `Local`.
    /// Hidden for the normal disabled default so local workflows are untouched.
    pub fn launch_shows_run_on(&self) -> bool {
        if self.sandboxes.launch_placement_explicit
            && self.sandboxes.launch_placement == SessionPlacement::Sandbox
        {
            return true;
        }
        self.launch_sandbox_settings()
            .is_some_and(|view| view.supported && view.settings.enabled)
    }

    /// The active launch placement for the current host and harness.
    ///
    /// An explicit (or latched) user choice always wins — even while settings are
    /// refreshing after a reconnect or after sandboxes are disabled — so a chosen
    /// `New sandbox` can never silently flip to `Local` before submission.
    /// Otherwise, defaults to `effective_default_placement` when enabled/configured
    /// and the selected harness is supported, or `Local` when disabled/unsupported.
    pub fn resolved_launch_placement(&self) -> SessionPlacement {
        if self.sandboxes.launch_placement_explicit {
            return self.sandboxes.launch_placement;
        }
        let Some(view) = self.launch_sandbox_settings() else {
            return SessionPlacement::Local;
        };
        if !view.supported || !view.settings.enabled {
            return SessionPlacement::Local;
        }
        if view.effective_default_placement == SessionPlacement::Sandbox
            && view.supported_harnesses.contains(&self.shell.launch_harness)
        {
            SessionPlacement::Sandbox
        } else {
            SessionPlacement::Local
        }
    }

    /// Explicitly choose `Local` or `New sandbox` in the launch surface.
    pub fn choose_launch_placement(&mut self, placement: SessionPlacement) {
        self.sandboxes.launch_placement = placement;
        self.sandboxes.launch_placement_explicit = true;
        self.shell.launch_error = None;
        if placement == SessionPlacement::Sandbox {
            self.ensure_launch_sandbox_data();
        }
    }

    /// Why launching in a new sandbox is currently blocked, or `None` when allowed
    /// (or when launching locally).
    pub fn launch_sandbox_block_reason(&self) -> Option<String> {
        if self.resolved_launch_placement() != SessionPlacement::Sandbox {
            return None;
        }
        if let Some(err) = self.launch_target_error() {
            return Some(err);
        }
        let Some(view) = self.launch_sandbox_settings() else {
            return Some(
                "Checking sandbox settings for this host… Wait for settings to load or switch Run on to Local."
                    .into(),
            );
        };
        if !view.supported {
            return Some(match view.unsupported_reason.as_deref() {
                Some(reason) if !reason.trim().is_empty() => {
                    format!("{reason} Switch Run on to Local to launch locally.")
                }
                _ => "This host does not support Sprites sandboxes. Switch Run on to Local to launch locally."
                    .into(),
            });
        }
        if !view.settings.enabled {
            return Some(
                "Sandboxes are turned off on this host. Switch Run on to Local or re-enable them in Settings › Experimental › Sandboxes."
                    .into(),
            );
        }
        if !view.supported_harnesses.contains(&self.shell.launch_harness) {
            return Some(
                "Sprites sandboxes support Claude and Codex only. Choose Claude, Codex, or run locally."
                    .into(),
            );
        }
        if !view.token_configured {
            return Some(
                "No Sprites token is configured on this host. Add one in Settings › Experimental › Sandboxes."
                    .into(),
            );
        }
        if !view.token_readable {
            return Some(
                "The saved Sprites token cannot be read. Re-enter it in Settings › Experimental › Sandboxes."
                    .into(),
            );
        }
        let limit = u32::from(super::settings::bounded_value(&view.settings.max_concurrent));
        if view.active_count >= limit {
            return Some(format!(
                "Sandbox concurrency limit reached ({}/{limit} active). Destroy an active sandbox or raise the limit in Settings.",
                view.active_count
            ));
        }
        if self.sandboxes.eligibility_loading {
            return Some("Checking whether this folder can launch a sandbox…".into());
        }
        if let Some(err) = &self.sandboxes.eligibility_error {
            return Some(err.clone());
        }
        if let Some(elig) = &self.sandboxes.eligibility {
            if !elig.eligible {
                return Some(elig.reason.clone().unwrap_or_else(|| {
                    "New sandboxes require an empty folder or a Git repository with at least one commit."
                        .into()
                }));
            }
        } else if self.conn == ConnState::Live {
            return Some("Checking whether this folder can launch a sandbox…".into());
        }
        None
    }

    /// Short muted hint describing the checked folder source when eligible.
    pub fn launch_sandbox_ready_hint(&self) -> Option<String> {
        if self.resolved_launch_placement() != SessionPlacement::Sandbox {
            return None;
        }
        let elig = self.sandboxes.eligibility.as_ref()?;
        if !elig.eligible {
            return None;
        }
        let kind = elig.source_kind?;
        let view = self.launch_sandbox_settings()?;
        let limit = super::settings::bounded_value(&view.settings.max_concurrent);
        Some(format!(
            "{} · {} ({}/{} active)",
            view.provider_label,
            source_kind_label(kind, elig.base_commit.as_deref()),
            view.active_count,
            limit
        ))
    }

    /// Ensure sandbox settings (for the target host) and folder eligibility (for
    /// the target project + worktree) are loaded while any launch surface is open.
    pub(crate) fn ensure_launch_sandbox_data(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        if self.tab != Tab::NewConversation && !self.shell.new_agent_open && !self.nav.palette.open
        {
            return;
        }
        let Some(net) = self.net.clone() else {
            return;
        };
        let host = self.launch_target_host();
        match host.as_deref() {
            None => {
                if self.sandboxes.local_settings.is_none() && !self.sandboxes.local_settings_pending
                {
                    self.sandboxes.local_settings_pending = true;
                    let epoch = self.sandboxes.local_settings_epoch;
                    net.send(NetCommand::HttpGet {
                        id: format!("sandbox:launch_settings_local:{epoch}"),
                        path: "/api/settings/sandboxes".into(),
                    });
                }
            }
            Some(host) => {
                if self.settings.hosts.is_none() {
                    self.ensure_hosts_loaded();
                    return;
                }
                if !self.mention_host_allowed(host) {
                    self.sandboxes.remote_settings.remove(host);
                    return;
                }
                let bound = self
                    .settings
                    .hosts
                    .as_ref()
                    .and_then(|o| o.peers.iter().find(|p| p.name == host))
                    .map(|p| p.host_id.clone());
                let epoch = self.sandboxes.remote_epoch;
                let entry = self.sandboxes.remote_settings.entry(host.to_owned()).or_default();
                if entry.bound_id.is_none() {
                    entry.bound_id = bound;
                }
                if entry.view.is_none() && !entry.pending && !entry.failed {
                    entry.pending = true;
                    net.send(NetCommand::HttpGet {
                        id: format!("sandbox:launch_settings_remote:{epoch}:{host}"),
                        path: on_host("/api/settings/sandboxes", Some(host)),
                    });
                }
            }
        }
        self.ensure_launch_sandbox_eligibility();
    }

    pub(crate) fn ensure_launch_sandbox_eligibility(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        if !self
            .launch_sandbox_settings()
            .is_some_and(|view| view.supported && view.settings.enabled)
        {
            return;
        }
        if self.launch_target_error().is_some() {
            return;
        }
        let Some(target) = self.current_launch_target() else {
            return;
        };
        let worktree_id = self.shell.launch_worktree.clone();
        let key = (
            target.target_project_id.clone(),
            target.host.clone(),
            worktree_id.clone(),
        );
        if self.sandboxes.eligibility_key.as_ref() == Some(&key)
            && (self.sandboxes.eligibility_loading
                || self.sandboxes.eligibility.is_some()
                || self.sandboxes.eligibility_error.is_some())
        {
            return;
        }
        let Some(net) = self.net.clone() else {
            return;
        };
        self.sandboxes.eligibility_key = Some(key);
        self.sandboxes.eligibility_seq = self.sandboxes.eligibility_seq.wrapping_add(1);
        let seq = self.sandboxes.eligibility_seq;
        self.sandboxes.eligibility_loading = true;
        self.sandboxes.eligibility = None;
        self.sandboxes.eligibility_error = None;

        let mut path = format!(
            "/api/projects/{}/sandbox-eligibility",
            url_encode_component(&target.target_project_id)
        );
        if let Some(wt) = worktree_id.as_deref() {
            path.push_str(&format!("?worktree_id={}", url_encode_component(wt)));
        }
        // Only append ?host= if target_project_id isn't already qualified with the host.
        let path = match target.host.as_deref() {
            Some(h) if !target.target_project_id.starts_with(&format!("{h}:")) => {
                on_host(&path, Some(h))
            }
            _ => path,
        };
        net.send(NetCommand::HttpGet {
            id: format!("sandbox:eligibility:{seq}"),
            path,
        });
    }

    pub(crate) fn sandboxes_on_connected(&mut self) {
        self.latch_active_sandbox_launch();
        self.sandboxes.local_settings_epoch = self.sandboxes.local_settings_epoch.wrapping_add(1);
        self.sandboxes.local_settings_pending = false;
        self.sandboxes.local_settings = None;
        self.sandboxes.remote_epoch = self.sandboxes.remote_epoch.wrapping_add(1);
        self.sandboxes.remote_settings.clear();
        self.sandboxes.clear_eligibility();
        self.sandboxes.fetching_workspaces.clear();
        self.sandboxes.pending_actions.clear();
        if let Some(modal) = self.sandboxes.destroy_modal.as_mut() {
            modal.busy = false;
        }
        self.sandboxes.patch_seq = self.sandboxes.patch_seq.wrapping_add(1);
        if let Some(modal) = self.sandboxes.retrieval_modal.as_mut() {
            modal.loading_patch = false;
        }
        self.sandboxes.git_loading.clear();
        for seq in self.sandboxes.git_status_seq.values_mut() {
            *seq = seq.wrapping_add(1);
        }
        self.sandboxes.git_patch_seq = self.sandboxes.git_patch_seq.wrapping_add(1);
        let reopen_git = self.sandboxes.git_modal.as_mut().map(|modal| {
            modal.busy = None;
            modal.invalidate_patches();
            (modal.sandbox_id.clone(), modal.host.clone())
        });
        if let Some((sid, host)) = reopen_git {
            self.sandbox_git_fetch(&sid, host.as_deref());
        }
        if self.launch_surface_open() {
            self.ensure_launch_sandbox_data();
        }
    }

    pub(crate) fn sandboxes_observe_hosts(&mut self) {
        self.latch_active_sandbox_launch();
        let Some(overview) = self.settings.hosts.as_ref() else {
            return;
        };
        let connected: HashMap<&str, &str> = overview
            .peers
            .iter()
            .filter(|peer| peer.link.state == PeerLinkState::Connected)
            .map(|peer| (peer.name.as_str(), peer.host_id.as_str()))
            .collect();
        let mut stale = Vec::new();
        for (name, entry) in self.sandboxes.remote_settings.iter_mut() {
            match connected.get(name.as_str()) {
                None => stale.push(name.clone()),
                Some(id) => match &entry.bound_id {
                    Some(bound) if bound != *id => stale.push(name.clone()),
                    None => entry.bound_id = Some((*id).to_owned()),
                    _ => {}
                },
            }
        }
        if !stale.is_empty() {
            for name in stale {
                self.sandboxes.remote_settings.remove(&name);
            }
            self.sandboxes.remote_epoch = self.sandboxes.remote_epoch.wrapping_add(1);
        }
    }

    pub(crate) fn sandboxes_on_data_changed(&mut self, payload: &Value) {
        let Some(topics) = payload.get("topics") else {
            return;
        };
        let topics: Vec<ChangeTopic> = serde_json::from_value(topics.clone()).unwrap_or_default();
        let sandboxes_changed = topics.contains(&ChangeTopic::Sandboxes);
        let settings_changed = topics.contains(&ChangeTopic::Settings);
        if !sandboxes_changed && !settings_changed {
            return;
        }
        self.latch_active_sandbox_launch();
        // Invalidate launcher caches so active_count / enabled / token changes reflect immediately.
        self.sandboxes.local_settings_epoch = self.sandboxes.local_settings_epoch.wrapping_add(1);
        self.sandboxes.local_settings_pending = false;
        self.sandboxes.local_settings = None;
        self.sandboxes.remote_epoch = self.sandboxes.remote_epoch.wrapping_add(1);
        self.sandboxes.remote_settings.clear();
        self.sandboxes.dashboard.loaded = false;

        if self.conn != ConnState::Live {
            return;
        }
        if self.tab == Tab::Sandboxes {
            self.refresh_sandboxes_dashboard();
        }
        if self.tab == Tab::NewConversation || self.shell.new_agent_open || self.nav.palette.open {
            self.ensure_launch_sandbox_data();
        }
        if sandboxes_changed {
            // Refresh the active sandboxed conversation workspace if one is open.
            let mut refreshed_git_id = None;
            if let Some(info) = self.active_conversation_sandbox() {
                self.sandbox_fetch_one(&info.sandbox_id, info.host.as_deref());
                if info.source_kind == SandboxSourceKind::GitBundle {
                    self.sandbox_git_fetch(&info.sandbox_id, info.host.as_deref());
                    refreshed_git_id = Some(info.sandbox_id);
                }
            }
            if let Some((sid, host)) = self
                .sandboxes
                .git_modal
                .as_ref()
                .map(|m| (m.sandbox_id.clone(), m.host.clone()))
                && refreshed_git_id.as_deref() != Some(sid.as_str())
            {
                self.sandbox_git_fetch(&sid, host.as_deref());
            }
            if self.tab == Tab::Settings {
                self.settings_sandboxes_read();
            }
        }
    }

    /// Fetch the latest `SandboxWorkspace` for one sandbox ID (deduplicated
    /// while a fetch for the same ID is already in flight).
    pub fn sandbox_fetch_one(&mut self, sandbox_id: &str, host: Option<&str>) {
        if self.conn != ConnState::Live {
            return;
        }
        if !self.sandboxes.fetching_workspaces.insert(sandbox_id.to_owned()) {
            return;
        }
        let Some(net) = &self.net else {
            self.sandboxes.fetching_workspaces.remove(sandbox_id);
            return;
        };
        net.send(NetCommand::HttpGet {
            id: format!("sandbox:get:{sandbox_id}"),
            path: sandbox_action_path(sandbox_id, "", host),
        });
    }

    /// Refresh stale sandbox `can_resume` state when workbench updates report a
    /// relevant sandboxed process exiting/stopping (or starting), since stopping
    /// an agent emits `Workbench`/`Context` changes rather than `Sandboxes`.
    pub(crate) fn sandboxes_on_process_status_changes(
        &mut self,
        changed: &[(String, String, Option<String>)],
    ) {
        if self.conn != ConnState::Live || changed.is_empty() {
            return;
        }
        let dash_host = self.sandboxes.dashboard.host.selected().map(str::to_owned);
        let dash_affected =
            changed.iter().any(|(_, _, host)| host.as_deref() == dash_host.as_deref());
        if dash_affected {
            if self.tab == Tab::Sandboxes {
                if !self.sandboxes.dashboard.loading() {
                    self.refresh_sandboxes_dashboard();
                }
            } else {
                self.sandboxes.dashboard.loaded = false;
            }
        }
        if self.tab == Tab::Conversation
            && let Some(active) = self.active_conversation_sandbox()
            && let Some(hit) = changed.iter().find(|(sess_id, sb_id, _)| {
                sb_id == &active.sandbox_id
                    || self.selected_session_id.as_deref() == Some(sess_id.as_str())
            })
        {
            self.sandbox_fetch_one(&active.sandbox_id, hit.2.as_deref().or(active.host.as_deref()));
        }
        if self.tab == Tab::Settings
            && self.settings.section == super::settings::SettingsSection::Sandboxes
            && !self.settings.sandboxes.loading
        {
            let settings_host = self.settings.host.selected();
            if changed.iter().any(|(_, _, host)| host.as_deref() == settings_host) {
                self.settings_sandboxes_read();
            }
        }
    }

    /// Merge full workspace details + session summary for the active conversation.
    pub fn active_conversation_sandbox(&self) -> Option<ActiveSandboxInfo> {
        let session = self.active_session();
        let conv_ws = self.conversation.sandbox.as_deref();
        let summary = session.and_then(|s| s.sandbox.as_ref());
        let placement = self
            .conversation
            .placement
            .or_else(|| session.map(|s| s.placement))
            .unwrap_or(SessionPlacement::Local);

        if placement != SessionPlacement::Sandbox && conv_ws.is_none() && summary.is_none() {
            return None;
        }

        let sandbox_id = conv_ws
            .map(|w| w.id.as_str())
            .or_else(|| summary.map(|s| s.sandbox_id.as_str()))?;
        let cached = self.sandboxes.workspaces.get(sandbox_id);

        // Prefer the freshest full workspace (`cached` if updated_at >= conv_ws, else `conv_ws`).
        let full = match (cached, conv_ws) {
            (Some(a), Some(b)) => {
                if a.updated_at >= b.updated_at {
                    Some(a)
                } else {
                    Some(b)
                }
            }
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        if let Some(ws) = full {
            // If the workbench summary has a newer `updated_at`, reflect its live state/phase.
            let use_summary = summary.is_some_and(|s| s.updated_at > ws.updated_at);
            let (state, phase, status_message, error, cleanup_verified) =
                if let (true, Some(s)) = (use_summary, summary) {
                    (
                        s.state,
                        s.phase,
                        s.status_message.clone(),
                        s.error.clone(),
                        s.cleanup_verified,
                    )
                } else {
                    (
                        ws.state,
                        ws.phase,
                        ws.status_message.clone(),
                        ws.error.clone(),
                        ws.cleanup_verified,
                    )
                };
            return Some(ActiveSandboxInfo {
                sandbox_id: ws.id.clone(),
                provider_label: ws.provider_label.clone(),
                sprite_name: ws.sprite_name.clone(),
                state,
                phase,
                status_message,
                error,
                source_kind: ws.source_kind,
                base_commit: ws.base_commit.clone(),
                remote_dir: Some(ws.remote_dir.clone()),
                source_path: Some(ws.source_path.clone()),
                can_resume: ws.can_resume,
                can_retrieve: ws.can_retrieve,
                can_cancel: ws.can_cancel || state == SandboxState::Provisioning,
                can_destroy: ws.can_destroy && state != SandboxState::Destroyed,
                cleanup_verified,
                last_retrieval: ws.last_retrieval.clone(),
                last_retrieved_at: ws
                    .last_retrieval
                    .as_ref()
                    .map(|r| r.retrieved_at.clone())
                    .or_else(|| summary.and_then(|s| s.last_retrieved_at.clone())),
                assigned_branch: ws
                    .assigned_branch
                    .clone()
                    .or_else(|| summary.and_then(|s| s.assigned_branch.clone()))
                    .or_else(|| {
                        self.sandboxes.git_statuses.get(&ws.id).map(|g| g.assigned_branch.clone())
                    }),
                imported_commit: ws
                    .imported_commit
                    .clone()
                    .or_else(|| summary.and_then(|s| s.imported_commit.clone()))
                    .or_else(|| {
                        self.sandboxes
                            .git_statuses
                            .get(&ws.id)
                            .and_then(|g| g.imported_commit.clone())
                    }),
                pushed_commit: ws
                    .pushed_commit
                    .clone()
                    .or_else(|| summary.and_then(|s| s.pushed_commit.clone()))
                    .or_else(|| {
                        self.sandboxes
                            .git_statuses
                            .get(&ws.id)
                            .and_then(|g| g.pushed_commit.clone())
                    }),
                pr_url: ws
                    .pr_url
                    .clone()
                    .or_else(|| summary.and_then(|s| s.pr_url.clone()))
                    .or_else(|| {
                        self.sandboxes
                            .git_statuses
                            .get(&ws.id)
                            .and_then(|g| g.pull_request.as_ref().map(|p| p.url.clone()))
                    }),
                has_publish_request: ws
                    .has_publish_request
                    .or_else(|| summary.and_then(|s| s.has_publish_request))
                    .unwrap_or_else(|| {
                        self.sandboxes
                            .git_statuses
                            .get(&ws.id)
                            .and_then(|g| g.publish_request.as_ref())
                            .is_some_and(|r| !r.dismissed)
                    }),
                unsent_prompts: ws.unsent_prompts.clone(),
                unconfirmed_prompts: ws.unconfirmed_prompts.clone(),
                host: ws.host.clone().or_else(|| session.and_then(|s| s.host.clone())),
                full: Some(ws.clone()),
            });
        }

        let s = summary?;
        Some(ActiveSandboxInfo {
            sandbox_id: s.sandbox_id.clone(),
            provider_label: s.provider_label.clone(),
            sprite_name: s.sprite_name.clone(),
            state: s.state,
            phase: s.phase,
            status_message: s.status_message.clone(),
            error: s.error.clone(),
            source_kind: s.source_kind,
            base_commit: s.base_commit.clone(),
            remote_dir: None,
            source_path: None,
            can_resume: s.state == SandboxState::Ready,
            can_retrieve: s.state == SandboxState::Ready,
            can_cancel: s.state == SandboxState::Provisioning,
            can_destroy: !matches!(s.state, SandboxState::Destroyed | SandboxState::Destroying),
            cleanup_verified: s.cleanup_verified,
            last_retrieval: None,
            last_retrieved_at: s.last_retrieved_at.clone(),
            assigned_branch: s.assigned_branch.clone(),
            imported_commit: s.imported_commit.clone(),
            pushed_commit: s.pushed_commit.clone(),
            pr_url: s.pr_url.clone(),
            has_publish_request: s.has_publish_request.unwrap_or(false),
            unsent_prompts: Vec::new(),
            unconfirmed_prompts: Vec::new(),
            host: session.and_then(|sess| sess.host.clone()),
            full: None,
        })
    }

    pub fn active_session_is_provisioning_sandbox(&self) -> bool {
        self.active_conversation_sandbox()
            .is_some_and(|info| info.state == SandboxState::Provisioning)
    }

    pub(crate) fn sandbox_host_for_id(&self, sandbox_id: &str) -> Option<String> {
        self.sandboxes
            .workspaces
            .get(sandbox_id)
            .and_then(|ws| ws.host.clone())
            .or_else(|| {
                self.settings
                    .sandboxes
                    .sandboxes
                    .as_ref()
                    .and_then(|list| list.iter().find(|w| w.id == sandbox_id))
                    .and_then(|w| w.host.clone())
            })
            .or_else(|| {
                self.sessions
                    .iter()
                    .find(|s| s.sandbox.as_ref().is_some_and(|sb| sb.sandbox_id == sandbox_id))
                    .and_then(|s| s.host.clone())
            })
    }

    /// Cancel in-flight provisioning for a sandbox (`POST /api/sandboxes/{id}/cancel`).
    pub fn sandbox_cancel(&mut self, sandbox_id: &str) {
        if self.sandboxes.pending_actions.contains_key(sandbox_id) {
            return;
        }
        self.sandboxes.action_errors.remove(sandbox_id);
        if self.conn == ConnState::Demo {
            if let Some(ws) = self.sandboxes.workspaces.get_mut(sandbox_id) {
                ws.state = SandboxState::Cancelled;
                ws.phase = SandboxPhase::Cancelled;
                ws.status_message = Some("Provisioning cancelled".into());
                ws.can_cancel = false;
                ws.can_resume = false;
                ws.can_retrieve = false;
                ws.can_destroy = false;
                ws.cleanup_verified = true;
                let ws_clone = ws.clone();
                self.adopt_sandbox_workspace(ws_clone);
            }
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let host = self.sandbox_host_for_id(sandbox_id);
        self.sandboxes
            .pending_actions
            .insert(sandbox_id.to_owned(), SandboxActionKind::Cancel);
        net.send(NetCommand::HttpPost {
            id: format!("sandbox:cancel:{sandbox_id}"),
            path: sandbox_action_path(sandbox_id, "/cancel", host.as_deref()),
            body: None,
        });
    }

    /// Resume a sandboxed agent against its existing Sprite (`POST /api/sandboxes/{id}/resume`).
    /// Works even when Experimental › Sandboxes is disabled; zero local fallback.
    pub fn sandbox_resume(&mut self, sandbox_id: &str) {
        if self.sandboxes.pending_actions.contains_key(sandbox_id) {
            return;
        }
        self.sandboxes.action_errors.remove(sandbox_id);
        if self.conn == ConnState::Demo {
            if let Some(ws) = self.sandboxes.workspaces.get_mut(sandbox_id) {
                ws.state = SandboxState::Ready;
                ws.phase = SandboxPhase::Ready;
                ws.status_message = Some("Sandbox resumed".into());
                let sid = ws.session_id.clone();
                let ws_clone = ws.clone();
                self.adopt_sandbox_workspace(ws_clone);
                if let Some(sess) = self.sessions.iter_mut().find(|s| s.id == sid) {
                    sess.status = "running".into();
                    sess.activity = "idle".into();
                }
            }
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let host = self.sandbox_host_for_id(sandbox_id);
        self.sandboxes
            .pending_actions
            .insert(sandbox_id.to_owned(), SandboxActionKind::Resume);
        net.send(NetCommand::HttpPost {
            id: format!("sandbox:resume:{sandbox_id}"),
            path: sandbox_action_path(sandbox_id, "/resume", host.as_deref()),
            body: None,
        });
    }

    /// Explicitly retrieve changes from a sandbox into Patterm-managed storage
    /// (`POST /api/sandboxes/{id}/retrieve`). Never mutates the local checkout.
    pub fn sandbox_retrieve(&mut self, sandbox_id: &str) {
        if self.sandboxes.pending_actions.contains_key(sandbox_id) {
            return;
        }
        self.sandboxes.action_errors.remove(sandbox_id);
        if self.conn == ConnState::Demo {
            if let Some(ws) = self.sandboxes.workspaces.get(sandbox_id).cloned() {
                let retrieval = ws.last_retrieval.clone().unwrap_or(SandboxRetrievalSummary {
                    id: "ret_demo_new".into(),
                    sandbox_id: ws.id.clone(),
                    source_kind: ws.source_kind,
                    retrieved_at: "2026-12-23T20:00:00Z".into(),
                    remote_head: ws.base_commit.clone(),
                    remote_branch: Some("main".into()),
                    base_commit: ws.base_commit.clone(),
                    changed_files: vec!["README.md".into()],
                    patch_path: Some(format!(
                        "/var/lib/patterm/sandboxes/{}/ret_demo_new.patch",
                        ws.id
                    )),
                    patch_bytes: 128,
                    patch_sha256: Some("abc123".into()),
                    bundle_path: Some(format!(
                        "/var/lib/patterm/sandboxes/{}/ret_demo_new.bundle",
                        ws.id
                    )),
                    bundle_bytes: 512,
                    archive_path: None,
                    archive_bytes: 0,
                    archive_sha256: None,
                    clean_apply_verified: Some(true),
                    commit_count: Some(1),
                    has_dirty_patch: Some(true),
                    publish_request: None,
                });
                self.sandboxes.retrieval_modal = Some(SandboxRetrievalModal {
                    sandbox_id: ws.id,
                    sprite_name: ws.sprite_name,
                    host: ws.host,
                    retrieval,
                    patch: Some(
                        "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1 +1,2 @@\n # Project\n+Updated in Sprites sandbox.\n"
                            .into(),
                    ),
                    truncated: false,
                    loading_patch: false,
                    error: None,
                });
            }
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let host = self.sandbox_host_for_id(sandbox_id);
        self.sandboxes
            .pending_actions
            .insert(sandbox_id.to_owned(), SandboxActionKind::Retrieve);
        net.send(NetCommand::HttpPost {
            id: format!("sandbox:retrieve:{sandbox_id}"),
            path: sandbox_action_path(sandbox_id, "/retrieve", host.as_deref()),
            body: None,
        });
    }

    /// Open the retrieval modal for an already-retrieved artifact and fetch its patch.
    pub fn sandbox_open_last_retrieval(&mut self, sandbox_id: &str) {
        let Some(ws) = self
            .sandboxes
            .workspaces
            .get(sandbox_id)
            .cloned()
            .or_else(|| {
                self.settings
                    .sandboxes
                    .sandboxes
                    .as_ref()
                    .and_then(|list| list.iter().find(|w| w.id == sandbox_id))
                    .cloned()
            })
            .or_else(|| {
                self.conversation.sandbox.as_deref().filter(|w| w.id == sandbox_id).cloned()
            })
        else {
            return;
        };
        let Some(retrieval) = ws.last_retrieval.clone() else {
            return;
        };
        let has_patch = retrieval.patch_path.is_some();
        let retrieval_id = retrieval.id.clone();
        self.sandboxes.patch_seq = self.sandboxes.patch_seq.wrapping_add(1);
        self.sandboxes.retrieval_modal = Some(SandboxRetrievalModal {
            sandbox_id: ws.id.clone(),
            sprite_name: ws.sprite_name.clone(),
            host: ws.host.clone(),
            retrieval,
            patch: if self.conn == ConnState::Demo && has_patch {
                Some("diff --git a/ui/crates/patterm-ui/src/views/settings.rs b/ui/crates/patterm-ui/src/views/settings.rs\n--- a/ui/crates/patterm-ui/src/views/settings.rs\n+++ b/ui/crates/patterm-ui/src/views/settings.rs\n@@ -10,3 +10,4 @@\n+// Sandbox changes retrieved into Patterm storage\n".into())
            } else {
                None
            },
            truncated: false,
            loading_patch: self.conn == ConnState::Live && has_patch,
            error: None,
        });
        if self.conn == ConnState::Live && has_patch {
            self.sandbox_fetch_patch(&ws.id, &retrieval_id, ws.host.as_deref());
        }
    }

    pub fn sandbox_fetch_patch(
        &mut self,
        sandbox_id: &str,
        retrieval_id: &str,
        host: Option<&str>,
    ) {
        let Some(net) = self.net.clone() else { return };
        self.sandboxes.patch_seq = self.sandboxes.patch_seq.wrapping_add(1);
        let seq = self.sandboxes.patch_seq;
        if let Some(modal) = self.sandboxes.retrieval_modal.as_mut() {
            modal.loading_patch = true;
            modal.error = None;
        }
        let suffix = format!("/retrievals/{}/patch", url_encode_component(retrieval_id));
        net.send(NetCommand::HttpGet {
            id: format!("sandbox:patch:{seq}:{sandbox_id}"),
            path: sandbox_action_path(sandbox_id, &suffix, host),
        });
    }

    pub fn sandbox_close_retrieval_modal(&mut self) {
        self.sandboxes.patch_seq = self.sandboxes.patch_seq.wrapping_add(1);
        self.sandboxes.retrieval_modal = None;
    }

    /// Open the explicit confirmation modal before destroying a sandbox.
    pub fn sandbox_open_destroy(&mut self, sandbox_id: &str) {
        let (sprite_name, host, running) = if let Some(ws) = self
            .sandboxes
            .workspaces
            .get(sandbox_id)
            .or_else(|| {
                self.settings
                    .sandboxes
                    .sandboxes
                    .as_ref()
                    .and_then(|list| list.iter().find(|w| w.id == sandbox_id))
            })
            .or_else(|| self.conversation.sandbox.as_deref().filter(|w| w.id == sandbox_id))
        {
            let running =
                self.sessions.iter().any(|s| {
                    s.id == ws.session_id && !super::conversation::session_ended(&s.status)
                }) || matches!(ws.state, SandboxState::Provisioning | SandboxState::Ready);
            (ws.sprite_name.clone(), ws.host.clone(), running)
        } else if let Some(sess) = self
            .sessions
            .iter()
            .find(|s| s.sandbox.as_ref().is_some_and(|sb| sb.sandbox_id == sandbox_id))
        {
            let sb = sess.sandbox.as_ref().unwrap();
            let running = !super::conversation::session_ended(&sess.status);
            (sb.sprite_name.clone(), sess.host.clone(), running)
        } else {
            return;
        };
        self.sandboxes.destroy_modal = Some(SandboxDestroyModal {
            sandbox_id: sandbox_id.to_owned(),
            sprite_name,
            host,
            running,
            confirm_input: TextEdit::new(""),
            busy: false,
            error: None,
        });
    }

    pub fn sandbox_close_destroy(&mut self) {
        self.sandboxes.destroy_modal = None;
    }

    /// Submit confirmed destroy (`POST /api/sandboxes/{id}/destroy`).
    pub fn sandbox_confirm_destroy(&mut self) {
        let Some(modal) = self.sandboxes.destroy_modal.as_ref() else {
            return;
        };
        if modal.busy {
            return;
        }
        if !modal.confirmed() {
            if let Some(m) = self.sandboxes.destroy_modal.as_mut() {
                m.error = Some(format!("Type {} to confirm destruction.", m.sprite_name));
            }
            return;
        }
        let sandbox_id = modal.sandbox_id.clone();
        let sprite_name = modal.sprite_name.clone();
        let host = modal.host.clone();
        let force = modal.running;

        if self.conn == ConnState::Demo {
            if let Some(ws) = self.sandboxes.workspaces.get_mut(&sandbox_id) {
                ws.state = SandboxState::Destroyed;
                ws.phase = SandboxPhase::Destroyed;
                ws.status_message = Some("Sprite destroyed and verified deleted".into());
                ws.can_cancel = false;
                ws.can_resume = false;
                ws.can_retrieve = false;
                ws.can_destroy = false;
                ws.cleanup_verified = true;
                ws.destroyed_at = Some("2026-12-23T20:15:00Z".into());
                let ws_clone = ws.clone();
                self.adopt_sandbox_workspace(ws_clone);
            }
            self.sandboxes.destroy_modal = None;
            return;
        }

        let Some(net) = self.net.clone() else { return };
        if let Some(m) = self.sandboxes.destroy_modal.as_mut() {
            m.busy = true;
            m.error = None;
        }
        self.sandboxes
            .pending_actions
            .insert(sandbox_id.clone(), SandboxActionKind::Destroy);
        let payload = DestroySandbox {
            confirm: true,
            confirm_name: Some(sprite_name),
            force,
        };
        net.send(NetCommand::HttpPost {
            id: format!("sandbox:destroy:{sandbox_id}"),
            path: sandbox_action_path(&sandbox_id, "/destroy", host.as_deref()),
            body: serde_json::to_value(&payload).ok(),
        });
    }

    /// Jump from Settings › Sandboxes (or any workspace list) straight to the
    /// sandbox's conversation, even when Sandboxes opt-in is disabled.
    pub fn sandbox_open_session(&mut self, sandbox_id: &str) {
        let ws = self
            .sandboxes
            .workspaces
            .get(sandbox_id)
            .cloned()
            .or_else(|| {
                self.sandboxes
                    .dashboard
                    .sandboxes
                    .as_ref()
                    .and_then(|list| list.iter().find(|w| w.id == sandbox_id))
                    .cloned()
            })
            .or_else(|| {
                self.settings
                    .sandboxes
                    .sandboxes
                    .as_ref()
                    .and_then(|list| list.iter().find(|w| w.id == sandbox_id))
                    .cloned()
            });
        let Some(ws) = ws else { return };
        if self.tab == Tab::Settings {
            self.settings_on_leave();
        }
        // Ensure the session is selectable even if it wasn't projected yet.
        // Do NOT set `selected_project_id` before `select_session`: `select_session`
        // relies on the project mismatch to call `bind_project`, which saves/swaps
        // per-project new-conversation drafts and resets launch/worktree state.
        if !self.sessions.iter().any(|s| s.id == ws.session_id) {
            let project_id = self
                .projects
                .iter()
                .find(|p| {
                    p.id == ws.project_id || p.remotes.iter().any(|r| r.project_id == ws.project_id)
                })
                .map(|p| p.id.clone())
                .unwrap_or_else(|| ws.project_id.clone());
            self.sessions.insert(
                0,
                SessionEntry {
                    id: ws.session_id.clone(),
                    project_id,
                    title: ws.sprite_name.clone(),
                    process_id: ws.process_id.clone(),
                    status: match ws.state {
                        SandboxState::Provisioning | SandboxState::Ready => "running".into(),
                        SandboxState::Failed => "failed".into(),
                        _ => "exited".into(),
                    },
                    activity: if ws.state == SandboxState::Provisioning {
                        "working".into()
                    } else {
                        "idle".into()
                    },
                    harness: ws.harness.as_str().to_owned(),
                    model: None,
                    host: ws.host.clone(),
                    status_label: None,
                    asking: None,
                    close_request: None,
                    snooze: None,
                    parent_id: None,
                    native_agents: Vec::new(),
                    activity_at: Some(ws.updated_at.clone()),
                    goal: ws.status_message.clone(),
                    placement: SessionPlacement::Sandbox,
                    sandbox: Some(sandbox_summary_from_workspace(&ws)),
                },
            );
        }
        self.sandboxes.upsert_workspace(ws.clone());
        let session_id = ws.session_id.clone();
        self.select_session(&session_id);
        self.conversation.placement = Some(SessionPlacement::Sandbox);
        self.conversation.sandbox = Some(Box::new(ws));
    }

    /// Store an updated `SandboxWorkspace` across the runtime cache, active
    /// conversation, matching session summary, and Settings › Sandboxes list.
    pub(crate) fn adopt_sandbox_workspace(&mut self, ws: SandboxWorkspace) {
        let summary = sandbox_summary_from_workspace(&ws);
        for sess in &mut self.sessions {
            if sess.id == ws.session_id
                || sess.sandbox.as_ref().is_some_and(|s| s.sandbox_id == ws.id)
            {
                sess.placement = SessionPlacement::Sandbox;
                sess.sandbox = Some(summary.clone());
            }
        }
        if self.conversation.sandbox.as_ref().is_some_and(|cur| cur.id == ws.id)
            || self.selected_session_id.as_deref() == Some(ws.session_id.as_str())
        {
            self.conversation.placement = Some(SessionPlacement::Sandbox);
            self.conversation.sandbox = Some(Box::new(ws.clone()));
        }
        if ws.host.as_deref() == self.settings.host.selected()
            && let Some(list) = self.settings.sandboxes.sandboxes.as_mut()
        {
            if let Some(existing) = list.iter_mut().find(|item| item.id == ws.id) {
                *existing = ws.clone();
            } else if ws.state != SandboxState::Destroyed
                || self.settings.sandboxes.include_destroyed
            {
                list.insert(0, ws.clone());
            }
            if !self.settings.sandboxes.include_destroyed {
                list.retain(|item| item.state != SandboxState::Destroyed);
            }
            let active = list
                .iter()
                .filter(|item| super::sandboxes_dashboard::is_active_sandbox(item))
                .count() as u32;
            if let Some(view) = self.settings.sandboxes.view.as_mut() {
                view.active_count = active;
            }
        }
        self.sandboxes_dashboard_mirror_workspace(&ws);
        self.sandboxes.upsert_workspace(ws);
    }

    /// Handle replies for `sandbox:*` HTTP requests.
    pub(crate) fn on_sandbox_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let rest = id.strip_prefix("sandbox:").unwrap_or(id);

        if self.on_sandbox_git_reply(rest, ok, result.clone(), error.clone()) {
            return;
        }

        if let Some(epoch_str) = rest.strip_prefix("launch_settings_local:") {
            if epoch_str.parse::<u32>().ok() != Some(self.sandboxes.local_settings_epoch) {
                return;
            }
            self.sandboxes.local_settings_pending = false;
            if ok
                && let Some(view) =
                    result.and_then(|v| serde_json::from_value::<SandboxSettingsView>(v).ok())
            {
                if !view.supported || !view.settings.enabled {
                    self.latch_active_sandbox_launch();
                }
                self.sandboxes.local_settings = Some(view);
                self.ensure_launch_sandbox_eligibility();
            }
            return;
        }

        if let Some(tail) = rest.strip_prefix("launch_settings_remote:") {
            let Some((epoch_str, host)) = tail.split_once(':') else {
                return;
            };
            if epoch_str.parse::<u32>().ok() != Some(self.sandboxes.remote_epoch) {
                return;
            }
            if !self.mention_host_allowed(host) {
                self.latch_active_sandbox_launch();
                self.sandboxes.remote_settings.remove(host);
                return;
            }
            let parsed = ok
                .then_some(result)
                .flatten()
                .and_then(|v| serde_json::from_value::<SandboxSettingsView>(v).ok());
            if parsed.as_ref().is_none_or(|view| !view.supported || !view.settings.enabled) {
                self.latch_active_sandbox_launch();
            }
            if let Some(entry) = self.sandboxes.remote_settings.get_mut(host) {
                entry.pending = false;
                if let Some(view) = parsed {
                    entry.view = Some(view);
                    entry.failed = false;
                } else {
                    entry.view = None;
                    entry.failed = true;
                }
            }
            self.ensure_launch_sandbox_eligibility();
            return;
        }

        if let Some(seq_str) = rest.strip_prefix("eligibility:") {
            if seq_str.parse::<u64>().ok() != Some(self.sandboxes.eligibility_seq) {
                return;
            }
            self.sandboxes.eligibility_loading = false;
            if ok
                && let Some(elig) =
                    result.and_then(|v| serde_json::from_value::<SandboxEligibility>(v).ok())
            {
                self.sandboxes.eligibility = Some(elig);
                self.sandboxes.eligibility_error = None;
            } else {
                self.sandboxes.eligibility = None;
                self.sandboxes.eligibility_error =
                    Some(error.unwrap_or_else(|| "Could not check folder eligibility.".into()));
            }
            return;
        }

        if let Some(sandbox_id) = rest.strip_prefix("get:") {
            self.sandboxes.fetching_workspaces.remove(sandbox_id);
            if ok
                && let Some(ws) =
                    result.and_then(|v| serde_json::from_value::<SandboxWorkspace>(v).ok())
            {
                self.adopt_sandbox_workspace(ws);
            }
            return;
        }

        if let Some(sandbox_id) = rest.strip_prefix("cancel:") {
            self.sandboxes.pending_actions.remove(sandbox_id);
            if ok
                && let Some(ws) =
                    result.and_then(|v| serde_json::from_value::<SandboxWorkspace>(v).ok())
            {
                let host = ws.host.clone();
                self.adopt_sandbox_workspace(ws);
                if let Some(h) = host.as_deref() {
                    self.sandboxes.remote_settings.remove(h);
                    self.sandboxes.remote_epoch = self.sandboxes.remote_epoch.wrapping_add(1);
                }
                self.request_workbench_sync(false);
                if self.tab == Tab::Sandboxes
                    && host.is_some()
                    && host.as_deref() == self.sandboxes.dashboard.host.selected()
                    && !self.sandboxes.dashboard.loading()
                {
                    self.refresh_sandboxes_dashboard();
                }
            } else {
                self.sandboxes.action_errors.insert(
                    sandbox_id.to_owned(),
                    error.unwrap_or_else(|| "Could not cancel sandbox provisioning.".into()),
                );
            }
            return;
        }

        if let Some(sandbox_id) = rest.strip_prefix("resume:") {
            self.sandboxes.pending_actions.remove(sandbox_id);
            self.conversation.restarting = false;
            if ok
                && let Some(resumed) =
                    result.and_then(|v| serde_json::from_value::<SandboxResumed>(v).ok())
            {
                let session_id = resumed.session_id.clone();
                let process_id = resumed.process_id.clone();
                let ws = resumed.sandbox;
                self.adopt_sandbox_workspace(ws.clone());
                if let Some(sess) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    sess.process_id = process_id;
                    sess.status = "running".into();
                } else {
                    self.sessions.insert(
                        0,
                        SessionEntry {
                            id: session_id.clone(),
                            project_id: ws.project_id.clone(),
                            title: resumed.name.clone(),
                            process_id,
                            status: "running".into(),
                            activity: "idle".into(),
                            harness: resumed.harness.clone(),
                            model: None,
                            host: ws.host.clone(),
                            status_label: None,
                            asking: None,
                            close_request: None,
                            snooze: None,
                            parent_id: None,
                            native_agents: Vec::new(),
                            activity_at: Some(ws.updated_at.clone()),
                            goal: ws.status_message.clone(),
                            placement: SessionPlacement::Sandbox,
                            sandbox: Some(sandbox_summary_from_workspace(&ws)),
                        },
                    );
                }
                if self.tab == Tab::Settings {
                    self.settings_on_leave();
                }
                self.select_session(&session_id);
                self.conversation.placement = Some(SessionPlacement::Sandbox);
                self.conversation.sandbox = Some(Box::new(ws));
                self.request_workbench_sync(false);
            } else {
                let err = error.unwrap_or_else(|| "Could not resume sandbox.".into());
                self.sandboxes.action_errors.insert(sandbox_id.to_owned(), err.clone());
                if self
                    .active_conversation_sandbox()
                    .is_some_and(|info| info.sandbox_id == sandbox_id)
                {
                    self.conversation.recovery_error = Some(err);
                }
            }
            return;
        }

        if let Some(sandbox_id) = rest.strip_prefix("retrieve:") {
            self.sandboxes.pending_actions.remove(sandbox_id);
            if ok
                && let Some(res) =
                    result.and_then(|v| serde_json::from_value::<SandboxRetrievalResult>(v).ok())
            {
                let ws = res.sandbox;
                let sprite_name = ws.sprite_name.clone();
                let host = ws.host.clone();
                let is_git = ws.source_kind == SandboxSourceKind::GitBundle;
                self.adopt_sandbox_workspace(ws);
                if is_git {
                    self.sandbox_git_fetch(sandbox_id, host.as_deref());
                }
                self.sandboxes.patch_seq = self.sandboxes.patch_seq.wrapping_add(1);
                self.sandboxes.retrieval_modal = Some(SandboxRetrievalModal {
                    sandbox_id: sandbox_id.to_owned(),
                    sprite_name,
                    host,
                    retrieval: res.retrieval,
                    patch: res.patch_preview,
                    truncated: false,
                    loading_patch: false,
                    error: None,
                });
            } else {
                self.sandboxes.action_errors.insert(
                    sandbox_id.to_owned(),
                    error.unwrap_or_else(|| "Could not retrieve changes from sandbox.".into()),
                );
            }
            return;
        }

        if let Some(tail) = rest.strip_prefix("patch:") {
            let Some((seq_str, sandbox_id)) = tail.split_once(':') else {
                return;
            };
            if seq_str.parse::<u64>().ok() != Some(self.sandboxes.patch_seq) {
                return;
            }
            if let Some(modal) = self.sandboxes.retrieval_modal.as_mut()
                && modal.sandbox_id == sandbox_id
            {
                modal.loading_patch = false;
                if ok
                    && let Some(patch) =
                        result.and_then(|v| serde_json::from_value::<SandboxPatch>(v).ok())
                {
                    if patch.retrieval_id != modal.retrieval.id {
                        return;
                    }
                    modal.patch = Some(patch.patch);
                    modal.truncated = patch.truncated;
                    modal.error = None;
                } else {
                    modal.error =
                        Some(error.unwrap_or_else(|| "Could not load patch preview.".into()));
                }
            }
            return;
        }

        if let Some(sandbox_id) = rest.strip_prefix("destroy:") {
            self.sandboxes.pending_actions.remove(sandbox_id);
            if ok
                && let Some(res) =
                    result.and_then(|v| serde_json::from_value::<SandboxDestroyResult>(v).ok())
            {
                let host = res.sandbox.host.clone();
                self.adopt_sandbox_workspace(res.sandbox);
                if let Some(h) = host.as_deref() {
                    // Paired-host relays do not forward `ChangeTopic::Sandboxes`, so
                    // drop stale cached remote settings to keep capacity notices accurate.
                    self.sandboxes.remote_settings.remove(h);
                    self.sandboxes.remote_epoch = self.sandboxes.remote_epoch.wrapping_add(1);
                }
                if self
                    .sandboxes
                    .destroy_modal
                    .as_ref()
                    .is_some_and(|m| m.sandbox_id == sandbox_id)
                {
                    self.sandboxes.destroy_modal = None;
                }
                self.shell.feedback = Some((
                    super::shell::Feedback::Notice(if res.verified_deleted {
                        "Sandbox destroyed and verified deleted".into()
                    } else {
                        "Sandbox destruction requested".into()
                    }),
                    None,
                ));
                self.request_workbench_sync(false);
                if self.tab == Tab::Settings {
                    self.settings_sandboxes_read();
                } else if self.tab == Tab::Sandboxes
                    && host.is_some()
                    && host.as_deref() == self.sandboxes.dashboard.host.selected()
                    && !self.sandboxes.dashboard.loading()
                {
                    self.refresh_sandboxes_dashboard();
                }
            } else {
                let err = error.unwrap_or_else(|| "Could not destroy sandbox.".into());
                self.sandboxes.action_errors.insert(sandbox_id.to_owned(), err.clone());
                if let Some(modal) = self.sandboxes.destroy_modal.as_mut()
                    && modal.sandbox_id == sandbox_id
                {
                    modal.busy = false;
                    modal.error = Some(err);
                }
            }
        }
    }

    /// Handle `POST /api/sandboxes/launch` reply (`LaunchedSandboxAgent`).
    pub(crate) fn on_sandbox_launch_reply(
        &mut self,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        self.shell.launch_pending = false;
        let launched = ok
            .then_some(result)
            .flatten()
            .and_then(|v| serde_json::from_value::<LaunchedSandboxAgent>(v).ok());
        let Some(launched) = launched else {
            self.shell.launch_origin = None;
            self.shell.launch_error =
                Some(error.unwrap_or_else(|| "Could not launch sandboxed agent.".into()));
            return;
        };

        // Clear hero draft & attachments if this launch came from the hero composer.
        if let Some((project, sent, files)) = self.shell.launch_origin.take() {
            let owner = super::conversation::UploadOwner::Launch(project.clone());
            if let Some(items) = self.supplemental_files.get_mut(&owner) {
                items.retain(|file| !files.contains(&file.id));
            }
            if self.selected_project_id.as_ref() == Some(&project)
                && self.shell.launch_prompt.text == sent
            {
                self.shell.launch_prompt = TextEdit::new("");
            } else if self.shell.launch_drafts.get(&project).is_some_and(|draft| draft.text == sent)
            {
                self.shell.launch_drafts.remove(&project);
            }
        }

        self.close_new_agent();
        let ws = launched.sandbox;
        if let Some(h) = ws.host.as_deref() {
            self.sandboxes.remote_settings.remove(h);
            self.sandboxes.remote_epoch = self.sandboxes.remote_epoch.wrapping_add(1);
        }
        let session_id = launched.session_id.clone();
        let project_id = ws.project_id.clone();
        if !self.sessions.iter().any(|s| s.id == session_id) {
            self.sessions.insert(
                0,
                SessionEntry {
                    id: session_id.clone(),
                    project_id,
                    title: launched.name.clone(),
                    process_id: launched.process_id.clone(),
                    status: "running".into(),
                    activity: "working".into(),
                    harness: launched.harness.clone(),
                    model: self.launch_selection().model,
                    host: ws.host.clone(),
                    status_label: None,
                    asking: None,
                    close_request: None,
                    snooze: None,
                    parent_id: None,
                    native_agents: Vec::new(),
                    activity_at: Some(ws.updated_at.clone()),
                    goal: ws.status_message.clone(),
                    placement: SessionPlacement::Sandbox,
                    sandbox: Some(sandbox_summary_from_workspace(&ws)),
                },
            );
        }
        self.adopt_sandbox_workspace(ws.clone());
        self.select_session(&session_id);
        self.conversation.placement = Some(SessionPlacement::Sandbox);
        self.conversation.sandbox = Some(Box::new(ws));
        self.request_workbench_sync(false);
    }
}

/// Build the `/api/sandboxes/launch` request body for launching a sandboxed agent.
pub(crate) fn launch_sandbox_payload(
    harness: HarnessId,
    selection: super::settings::LaunchSelection,
    project_id: String,
    worktree_id: Option<String>,
    prompt: String,
    hero: bool,
    files: Vec<patterm_protocol::agents::AgentAttachment>,
) -> LaunchSandboxAgent {
    LaunchSandboxAgent {
        harness: Some(harness),
        preset: selection.preset_id,
        model: selection.model,
        reasoning: selection.reasoning,
        service_tier: selection.service_tier,
        project_id,
        worktree_id,
        name: None,
        initial_prompt: (!prompt.is_empty()).then_some(prompt),
        initial_attachments: if hero { files } else { Vec::new() },
    }
}

/// Parse a `SandboxList` JSON response safely.
pub(crate) fn parse_sandbox_list(val: Value) -> Option<Vec<SandboxWorkspace>> {
    serde_json::from_value::<SandboxList>(val).ok().map(|list| list.sandboxes)
}
