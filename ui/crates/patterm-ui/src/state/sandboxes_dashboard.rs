//! Standalone Sandboxes dashboard state (`Tab::Sandboxes`): per-host capacity,
//! readiness and cleanup health, daily launches chart, project & status filters,
//! and searchable workspace list reusing `/api/sandboxes?include_destroyed=true`
//! and `/api/settings/sandboxes`.
//!
//! No estimated cost or runtime is derived here — every figure comes strictly
//! from persisted sandbox lifecycle records and host settings.

use std::collections::{BTreeMap, HashMap};

use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::hosts::PeerHost;
use patterm_protocol::sandboxes::{
    PROVIDER_LABEL, SandboxList, SandboxPhase, SandboxProvider, SandboxRetrievalSummary,
    SandboxSettingsView, SandboxSourceKind, SandboxState, SandboxWorkspace,
};
use rune::TextEdit;
use rune_kit::{ComboboxOption, ComboboxState};
use serde_json::Value;

use super::hosts::HostScope;
use super::routines::{DEMO_NOW, format_iso, now_secs, parse_iso};
use super::sandboxes::{demo_settings_view, source_kind_label};
use super::settings::{SettingsSection, bounded_value};
use super::types::ProjectEntry;
use super::{AppState, ConnState, Tab};
use crate::net::NetCommand;

/// Time range filter for dashboard launch activity & readiness stats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxDashboardRange {
    Today,
    Week,
    Month,
    Quarter,
    All,
}

impl SandboxDashboardRange {
    pub const ALL: [Self; 5] = [
        Self::Today,
        Self::Week,
        Self::Month,
        Self::Quarter,
        Self::All,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::Quarter => "90d",
            Self::All => "All",
        }
    }

    pub fn days(self) -> Option<u32> {
        match self {
            Self::Today => Some(1),
            Self::Week => Some(7),
            Self::Month => Some(30),
            Self::Quarter => Some(90),
            Self::All => None,
        }
    }
}

/// Workspace list status filter pills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxStatusFilter {
    All,
    Active,
    Attention,
    Destroyed,
}

impl SandboxStatusFilter {
    pub const ALL: [Self; 4] = [Self::All, Self::Active, Self::Attention, Self::Destroyed];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Active => "Active",
            Self::Attention => "Needs attention",
            Self::Destroyed => "Destroyed",
        }
    }
}

/// Standalone Sandboxes dashboard UI state (stored inside boxed `SandboxesUiState`).
pub struct SandboxDashboardState {
    /// Host whose sandboxes & settings are shown (`None` = this host).
    pub host: HostScope,
    pub settings: Option<SandboxSettingsView>,
    pub sandboxes: Option<Vec<SandboxWorkspace>>,
    pub loading_settings: bool,
    pub loading_list: bool,
    pub loaded: bool,
    /// Last failure loading `/api/settings/sandboxes` for the selected host.
    pub settings_error: Option<String>,
    /// Last failure loading `/api/sandboxes?include_destroyed=true` for the selected host.
    pub list_error: Option<String>,
    pub range: SandboxDashboardRange,
    /// Optional project ID filter (`None` = all projects on the selected host).
    pub project_filter: Option<String>,
    pub project_combo: ComboboxState,
    pub status_filter: SandboxStatusFilter,
    pub search: TextEdit,
    pub hovered_day: Option<usize>,
    /// Fixed demo clock; `None` reads the system clock.
    pub clock: Option<i64>,
}

impl Default for SandboxDashboardState {
    fn default() -> Self {
        Self::live()
    }
}

impl SandboxDashboardState {
    pub fn live() -> Self {
        Self {
            host: HostScope::default(),
            settings: None,
            sandboxes: None,
            loading_settings: false,
            loading_list: false,
            loaded: false,
            settings_error: None,
            list_error: None,
            range: SandboxDashboardRange::Month,
            project_filter: None,
            project_combo: ComboboxState::default(),
            status_filter: SandboxStatusFilter::All,
            search: TextEdit::new(""),
            hovered_day: None,
            clock: None,
        }
    }

    pub fn demo() -> Self {
        Self {
            settings: Some(demo_settings_view(true, true, 2, 3)),
            sandboxes: Some(demo_dashboard_sandboxes()),
            loaded: true,
            clock: Some(DEMO_NOW),
            ..Self::live()
        }
    }

    pub fn reset_for_live(&mut self) {
        *self = Self::live();
    }

    pub fn now(&self) -> i64 {
        self.clock.unwrap_or_else(now_secs)
    }

    pub fn loading(&self) -> bool {
        self.loading_settings || self.loading_list
    }

    /// Combined error text preserving both settings and list failures regardless
    /// of reply order.
    pub fn error_message(&self) -> Option<String> {
        match (self.settings_error.as_deref(), self.list_error.as_deref()) {
            (None, None) => None,
            (Some(e), None) | (None, Some(e)) => Some(e.to_owned()),
            (Some(a), Some(b)) if a == b => Some(a.to_owned()),
            (Some(a), Some(b)) => Some(format!("{a}\n{b}")),
        }
    }

    pub fn text_focused(&self) -> bool {
        self.search.focused || self.project_combo.is_open()
    }
}

/// One day's stacked launch counts by harness for the daily launches chart.
pub struct SandboxDayColumn {
    pub day: String,
    pub segments: Vec<(&'static str, u32)>,
    pub total: u32,
}

/// Derived dashboard metrics computed strictly from real lifecycle timestamps
/// and host settings (zero estimated cost or runtime).
pub struct SandboxDashboardMetrics {
    pub active_count: Option<u32>,
    pub ready_count: u32,
    pub ready_error_count: u32,
    pub provisioning_count: u32,
    pub max_concurrent: Option<u32>,
    pub total_workspaces: u32,
    pub attention_count: u32,
    pub failed_total: u32,
    pub unverified_cleanup_total: u32,
    pub archived_prompts_total: u32,
    pub launches_in_range: u32,
    pub reached_ready_count: u32,
    pub ready_rate_percent: Option<i64>,
    pub median_ready_secs: Option<i64>,
    pub failed_in_range: u32,
    pub unverified_in_range: u32,
    pub daily_columns: Vec<SandboxDayColumn>,
    pub chart_series: Vec<&'static str>,
    /// True when `range == All` has launches older than the chart's 90-day UTC window.
    pub chart_clipped_to_90_days: bool,
}

/// True when a sandbox currently counts as active/in-flight on the host.
pub fn is_active_sandbox(ws: &SandboxWorkspace) -> bool {
    matches!(
        ws.state,
        SandboxState::Provisioning
            | SandboxState::Ready
            | SandboxState::Cancelling
            | SandboxState::Destroying
    )
}

/// True when a workspace carries a persisted non-empty error (including a
/// `Ready` sandbox whose Destroy failed and was restored to `Ready`).
pub fn has_workspace_error(ws: &SandboxWorkspace) -> bool {
    ws.error.as_deref().is_some_and(|e| !e.trim().is_empty())
}

/// True when a sandbox is healthy and ready (`Ready` with no persisted error).
pub fn is_healthy_ready(ws: &SandboxWorkspace) -> bool {
    ws.state == SandboxState::Ready && !has_workspace_error(ws)
}

/// True when a sandbox lacks verified remote Sprite cleanup: either a terminal
/// state (`Failed` / `Cancelled` / `Destroyed`) without verified cleanup, or a
/// `Ready` sandbox restored after a failed Destroy (`error` present and
/// `cleanup_verified == false`).
pub fn cleanup_unverified(ws: &SandboxWorkspace) -> bool {
    !ws.cleanup_verified
        && (matches!(
            ws.state,
            SandboxState::Failed | SandboxState::Cancelled | SandboxState::Destroyed
        ) || (ws.state == SandboxState::Ready && has_workspace_error(ws)))
}

/// True when a workspace needs owner attention (failed, persisted error such as
/// a failed destroy on a `Ready` workspace, unverified cleanup, or archived
/// unsent/unconfirmed prompts).
pub fn needs_attention(ws: &SandboxWorkspace) -> bool {
    ws.state == SandboxState::Failed
        || has_workspace_error(ws)
        || cleanup_unverified(ws)
        || !ws.unsent_prompts.is_empty()
        || !ws.unconfirmed_prompts.is_empty()
}

/// Elapsed seconds between `created_at` and `ready_at` when both timestamps are
/// present and valid. Never uses `destroyed_at` or estimates runtime.
pub fn ready_duration_secs(ws: &SandboxWorkspace) -> Option<i64> {
    let created = parse_iso(&ws.created_at)?;
    let ready = parse_iso(ws.ready_at.as_deref()?)?;
    Some((ready - created).max(0))
}

/// Compact human duration for time-to-ready (`"24s"`, `"1m 12s"`, `"2h 04m"`).
pub fn format_duration_secs(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem}s")
        }
    } else {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        format!("{hours}h {mins:02}m")
    }
}

fn day_key_from_epoch(secs: i64) -> String {
    format_iso(secs).get(..10).unwrap_or("1970-01-01").to_owned()
}

fn workspace_day_key(ws: &SandboxWorkspace) -> Option<String> {
    parse_iso(&ws.created_at).map(day_key_from_epoch)
}

fn harness_series_key(harness: HarnessId) -> &'static str {
    match harness {
        HarnessId::Codex => "codex",
        HarnessId::Claude => "claude",
        HarnessId::OpenCode => "opencode",
        HarnessId::Agy => "agy",
    }
}

const CHART_HARNESSES: [&str; 4] = ["codex", "claude", "opencode", "agy"];

fn day_keys_for_range(
    workspaces: &[&SandboxWorkspace],
    range: SandboxDashboardRange,
    now: i64,
) -> (Vec<String>, bool) {
    let today_start = now - now.rem_euclid(86_400);
    let (span_days, clipped_to_90_days): (i64, bool) = match range.days() {
        Some(d) => (i64::from(d), false),
        None => {
            let earliest = workspaces
                .iter()
                .filter_map(|ws| parse_iso(&ws.created_at))
                .min()
                .map(|t| t - t.rem_euclid(86_400));
            match earliest {
                Some(first_day) => {
                    let days = ((today_start - first_day) / 86_400) + 1;
                    (days.clamp(7, 90), days > 90)
                }
                None => (14, false),
            }
        }
    };
    let start = today_start - (span_days - 1) * 86_400;
    let keys = (0..span_days).map(|i| day_key_from_epoch(start + i * 86_400)).collect();
    (keys, clipped_to_90_days)
}

/// Whole-number Y-axis ticks covering `max` launches per day.
pub fn launch_chart_ticks(max: u32) -> Vec<u32> {
    let max = max.max(1);
    let rough = (max as f64 / 3.0).max(1.0);
    let power = 10f64.powf(rough.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|f| (f * power).ceil().max(1.0) as u32)
        .find(|&c| c as f64 >= rough)
        .unwrap_or(rough.ceil() as u32)
        .max(1);
    let mut ticks = vec![0, step, step * 2];
    if step * 2 < max {
        ticks.push(step * 3);
    }
    ticks
}

/// Resolve a readable project name for a workspace from the workbench project
/// list, falling back to the last path component of `source_path`.
pub fn workspace_project_name(ws: &SandboxWorkspace, projects: &[ProjectEntry]) -> String {
    if let Some(p) = projects
        .iter()
        .find(|p| p.id == ws.project_id || p.remotes.iter().any(|r| r.project_id == ws.project_id))
    {
        return p.name.clone();
    }
    ws.source_path
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|seg| !seg.is_empty())
        .unwrap_or(&ws.project_id)
        .to_owned()
}

/// Build searchable project filter options from the selected host's sandboxes.
pub fn dashboard_project_options(
    workspaces: &[SandboxWorkspace],
    projects: &[ProjectEntry],
) -> Vec<ComboboxOption> {
    let mut counts: HashMap<String, (String, usize)> = HashMap::new();
    for ws in workspaces {
        let name = workspace_project_name(ws, projects);
        counts.entry(ws.project_id.clone()).or_insert((name, 0)).1 += 1;
    }
    let mut entries: Vec<(String, String, usize)> =
        counts.into_iter().map(|(id, (name, n))| (id, name, n)).collect();
    entries.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()).then_with(|| a.0.cmp(&b.0)));

    let mut out = vec![ComboboxOption::new("", "All projects").detail(format!(
        "{} {}",
        workspaces.len(),
        if workspaces.len() == 1 {
            "workspace"
        } else {
            "workspaces"
        }
    ))];
    for (id, name, count) in entries {
        out.push(ComboboxOption::new(id, name).detail(format!(
            "{count} {}",
            if count == 1 {
                "workspace"
            } else {
                "workspaces"
            }
        )));
    }
    out
}

/// Compute all dashboard summary cards, readiness stats, and daily launch bars.
pub fn compute_dashboard_metrics(
    workspaces: Option<&[SandboxWorkspace]>,
    settings: Option<&SandboxSettingsView>,
    range: SandboxDashboardRange,
    project_filter: Option<&str>,
    now: i64,
) -> SandboxDashboardMetrics {
    let list = workspaces.unwrap_or(&[]);
    let ready_count = list.iter().filter(|w| is_healthy_ready(w)).count() as u32;
    let ready_error_count = list
        .iter()
        .filter(|w| w.state == SandboxState::Ready && has_workspace_error(w))
        .count() as u32;
    let provisioning_count =
        list.iter().filter(|w| w.state == SandboxState::Provisioning).count() as u32;
    let derived_active = list.iter().filter(|w| is_active_sandbox(w)).count() as u32;
    // The dashboard reads the complete host list (`/api/sandboxes?include_destroyed=true`).
    // Prefer its derived active count over `settings.active_count` so paired hosts (whose
    // relay does not forward `ChangeTopic::Sandboxes`) reflect Destroy/Cancel immediately.
    let active_count = match (workspaces.is_some(), settings) {
        (true, _) => Some(derived_active),
        (false, Some(v)) => Some(v.active_count),
        (false, None) => None,
    };
    let max_concurrent = settings.map(|v| u32::from(bounded_value(&v.settings.max_concurrent)));
    let total_workspaces = list.len() as u32;

    let failed_total = list.iter().filter(|w| w.state == SandboxState::Failed).count() as u32;
    let unverified_cleanup_total = list.iter().filter(|w| cleanup_unverified(w)).count() as u32;
    let archived_prompts_total = list
        .iter()
        .filter(|w| !w.unsent_prompts.is_empty() || !w.unconfirmed_prompts.is_empty())
        .count() as u32;
    let attention_count = list.iter().filter(|w| needs_attention(w)).count() as u32;

    let project_scoped: Vec<&SandboxWorkspace> = list
        .iter()
        .filter(|ws| project_filter.is_none_or(|pid| ws.project_id == pid))
        .collect();

    let (day_keys, chart_clipped_to_90_days) = day_keys_for_range(&project_scoped, range, now);
    let cutoff_epoch = range.days().map(|d| {
        let today_start = now - now.rem_euclid(86_400);
        today_start - (i64::from(d) - 1) * 86_400
    });

    let in_range: Vec<&SandboxWorkspace> = project_scoped
        .iter()
        .copied()
        .filter(|ws| match cutoff_epoch {
            None => true,
            Some(cutoff) => parse_iso(&ws.created_at).is_some_and(|at| at >= cutoff),
        })
        .collect();

    let launches_in_range = in_range.len() as u32;
    let mut ready_durations: Vec<i64> =
        in_range.iter().filter_map(|ws| ready_duration_secs(ws)).collect();
    ready_durations.sort_unstable();
    let reached_ready_count = in_range
        .iter()
        .filter(|ws| ws.ready_at.is_some() || ws.state == SandboxState::Ready)
        .count() as u32;
    let ready_rate_percent = (launches_in_range > 0).then(|| {
        ((f64::from(reached_ready_count) / f64::from(launches_in_range)) * 100.0).round() as i64
    });
    let median_ready_secs = if ready_durations.is_empty() {
        None
    } else {
        let mid = ready_durations.len() / 2;
        if ready_durations.len() % 2 == 1 {
            Some(ready_durations[mid])
        } else {
            Some((ready_durations[mid - 1] + ready_durations[mid]) / 2)
        }
    };
    let failed_in_range =
        in_range.iter().filter(|ws| ws.state == SandboxState::Failed).count() as u32;
    let unverified_in_range = in_range.iter().filter(|ws| cleanup_unverified(ws)).count() as u32;

    let mut per_day: BTreeMap<String, HashMap<&'static str, u32>> =
        day_keys.iter().map(|d| (d.clone(), HashMap::new())).collect();
    for ws in &in_range {
        if let Some(day) = workspace_day_key(ws)
            && let Some(bucket) = per_day.get_mut(&day)
        {
            *bucket.entry(harness_series_key(ws.harness)).or_insert(0) += 1;
        }
    }

    let chart_series: Vec<&'static str> = CHART_HARNESSES
        .into_iter()
        .filter(|h| per_day.values().any(|b| b.get(h).copied().unwrap_or(0) > 0))
        .collect();

    let daily_columns: Vec<SandboxDayColumn> = day_keys
        .into_iter()
        .map(|day| {
            let bucket = per_day.get(&day);
            let segments: Vec<(&'static str, u32)> = chart_series
                .iter()
                .filter_map(|&h| {
                    let v = bucket.and_then(|b| b.get(h).copied()).unwrap_or(0);
                    (v > 0).then_some((h, v))
                })
                .collect();
            let total = segments.iter().map(|(_, v)| *v).sum();
            SandboxDayColumn {
                day,
                segments,
                total,
            }
        })
        .collect();

    SandboxDashboardMetrics {
        active_count,
        ready_count,
        ready_error_count,
        provisioning_count,
        max_concurrent,
        total_workspaces,
        attention_count,
        failed_total,
        unverified_cleanup_total,
        archived_prompts_total,
        launches_in_range,
        reached_ready_count,
        ready_rate_percent,
        median_ready_secs,
        failed_in_range,
        unverified_in_range,
        daily_columns,
        chart_series,
        chart_clipped_to_90_days,
    }
}

/// Filter & sort workspaces for the dashboard list by project, status, and
/// multi-term case-insensitive search.
pub fn filter_dashboard_workspaces<'a>(
    workspaces: &'a [SandboxWorkspace],
    projects: &[ProjectEntry],
    project_filter: Option<&str>,
    status_filter: SandboxStatusFilter,
    query: &str,
) -> Vec<&'a SandboxWorkspace> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut rows: Vec<&SandboxWorkspace> = workspaces
        .iter()
        .filter(|ws| project_filter.is_none_or(|pid| ws.project_id == pid))
        .filter(|ws| match status_filter {
            SandboxStatusFilter::All => true,
            SandboxStatusFilter::Active => is_active_sandbox(ws),
            SandboxStatusFilter::Attention => needs_attention(ws),
            SandboxStatusFilter::Destroyed => {
                matches!(ws.state, SandboxState::Destroyed | SandboxState::Cancelled)
            }
        })
        .filter(|ws| {
            if terms.is_empty() {
                return true;
            }
            let project_name = workspace_project_name(ws, projects);
            let hay = format!(
                "{} {} {} {} {} {} {} {} {} {}",
                ws.sprite_name,
                ws.id,
                project_name,
                ws.source_path,
                ws.harness.label(),
                ws.harness.as_str(),
                ws.state.as_str(),
                ws.assigned_branch.as_deref().unwrap_or(""),
                ws.error.as_deref().unwrap_or(""),
                source_kind_label(ws.source_kind, ws.base_commit.as_deref()),
            )
            .to_lowercase();
            terms.iter().all(|term| hay.contains(term.as_str()))
        })
        .collect();
    rows.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
    rows
}

/// Deterministic offline demo workspaces spanning 14 days (never used live).
pub fn demo_dashboard_sandboxes() -> Vec<SandboxWorkspace> {
    let day = |days_ago: i64, hour: i64| -> i64 {
        let base = DEMO_NOW - DEMO_NOW.rem_euclid(86_400);
        base - days_ago * 86_400 + hour * 3600
    };
    let make = |id: &str,
                project_id: &str,
                source_path: &str,
                sprite_name: &str,
                harness: HarnessId,
                state: SandboxState,
                phase: SandboxPhase,
                created: i64,
                ready_delta: Option<i64>,
                destroyed_delta: Option<i64>,
                cleanup_verified: bool,
                error: Option<&str>,
                unsent: Vec<&str>| SandboxWorkspace {
        id: id.into(),
        project_id: project_id.into(),
        session_id: format!("sess_{id}"),
        process_id: format!("proc_{id}"),
        worktree_id: None,
        harness,
        provider: SandboxProvider::Sprites,
        provider_label: PROVIDER_LABEL.into(),
        sprite_name: sprite_name.into(),
        sprite_id: Some(format!("spr_{id}")),
        state,
        phase,
        status_message: Some(match state {
            SandboxState::Ready => "Sandbox ready".into(),
            SandboxState::Provisioning => "Syncing committed Git bundle into /workspace…".into(),
            SandboxState::Failed => "Provisioning failed while bootstrapping Sprite".into(),
            SandboxState::Destroyed if cleanup_verified => {
                "Sprite destroyed and verified deleted".into()
            }
            SandboxState::Destroyed => "Destroy completed; remote 404 verification pending".into(),
            _ => "Ended".into(),
        }),
        error: error.map(str::to_owned),
        source_kind: SandboxSourceKind::GitBundle,
        source_path: source_path.into(),
        base_commit: Some("a1b2c3d4e5f67890".into()),
        remote_dir: "/workspace".into(),
        can_resume: state == SandboxState::Ready,
        can_retrieve: state == SandboxState::Ready,
        can_cancel: state == SandboxState::Provisioning,
        can_destroy: !matches!(state, SandboxState::Destroyed | SandboxState::Destroying),
        cleanup_verified,
        cleanup_verified_at: cleanup_verified
            .then(|| destroyed_delta.map(|d| format_iso(created + d)))
            .flatten(),
        last_retrieval: (state == SandboxState::Ready).then(|| SandboxRetrievalSummary {
            id: format!("ret_{id}"),
            sandbox_id: id.into(),
            source_kind: SandboxSourceKind::GitBundle,
            retrieved_at: format_iso(created + 1800),
            remote_head: Some("f0e1d2c3b4a59687".into()),
            remote_branch: Some("main".into()),
            base_commit: Some("a1b2c3d4e5f67890".into()),
            changed_files: vec!["ui/crates/patterm-ui/src/views/usage.rs".into()],
            patch_path: Some(format!("/var/lib/patterm/sandboxes/{id}/ret.patch")),
            patch_bytes: 412,
            patch_sha256: Some("e3b0c44298fc1c14".into()),
            bundle_path: Some(format!("/var/lib/patterm/sandboxes/{id}/ret.bundle")),
            bundle_bytes: 1824,
            archive_path: None,
            archive_bytes: 0,
            archive_sha256: None,
            clean_apply_verified: Some(true),
            commit_count: Some(2),
            has_dirty_patch: Some(true),
            publish_request: None,
        }),
        created_at: format_iso(created),
        ready_at: ready_delta.map(|d| format_iso(created + d)),
        destroyed_at: destroyed_delta.map(|d| format_iso(created + d)),
        updated_at: format_iso(created + destroyed_delta.or(ready_delta).unwrap_or(120)),
        host: None,
        assigned_branch: Some(format!("patterm/sb-{id}")),
        imported_commit: None,
        pushed_commit: None,
        pr_url: None,
        has_publish_request: None,
        unsent_prompts: unsent.into_iter().map(str::to_owned).collect(),
        unconfirmed_prompts: Vec::new(),
    };

    vec![
        make(
            "sandbox_demo_1",
            "proj_patterm",
            "/srv/repos/patterm-desktop",
            "patterm-patterm-4821",
            HarnessId::Codex,
            SandboxState::Ready,
            SandboxPhase::Ready,
            day(0, 9),
            Some(28),
            None,
            false,
            None,
            vec![],
        ),
        make(
            "sandbox_demo_2",
            "proj_patterm",
            "/srv/repos/patterm-desktop",
            "patterm-patterm-4902",
            HarnessId::Claude,
            SandboxState::Provisioning,
            SandboxPhase::SyncingSource,
            day(0, 11),
            None,
            None,
            false,
            None,
            vec![],
        ),
        make(
            "sandbox_demo_3",
            "proj_api",
            "/srv/repos/billing-api",
            "patterm-billing-4710",
            HarnessId::Claude,
            SandboxState::Failed,
            SandboxPhase::Failed,
            day(1, 15),
            None,
            None,
            false,
            Some("Sprites API returned 503 while starting sandbox container."),
            vec!["Run the migration check after updating the billing schema."],
        ),
        make(
            "sandbox_demo_4",
            "proj_patterm",
            "/srv/repos/patterm-desktop",
            "patterm-patterm-4611",
            HarnessId::Codex,
            SandboxState::Destroyed,
            SandboxPhase::Destroyed,
            day(2, 10),
            Some(24),
            Some(3200),
            true,
            None,
            vec![],
        ),
        make(
            "sandbox_demo_5",
            "proj_api",
            "/srv/repos/billing-api",
            "patterm-billing-4550",
            HarnessId::Codex,
            SandboxState::Destroyed,
            SandboxPhase::Destroyed,
            day(4, 14),
            Some(35),
            Some(2800),
            false,
            None,
            vec![],
        ),
        make(
            "sandbox_demo_6",
            "proj_patterm",
            "/srv/repos/patterm-desktop",
            "patterm-patterm-4412",
            HarnessId::Claude,
            SandboxState::Destroyed,
            SandboxPhase::Destroyed,
            day(4, 16),
            Some(31),
            Some(4100),
            true,
            None,
            vec![],
        ),
        make(
            "sandbox_demo_7",
            "proj_patterm",
            "/srv/repos/patterm-desktop",
            "patterm-patterm-4209",
            HarnessId::Codex,
            SandboxState::Destroyed,
            SandboxPhase::Destroyed,
            day(7, 11),
            Some(22),
            Some(2400),
            true,
            None,
            vec![],
        ),
        make(
            "sandbox_demo_8",
            "proj_api",
            "/srv/repos/billing-api",
            "patterm-billing-4101",
            HarnessId::Claude,
            SandboxState::Destroyed,
            SandboxPhase::Destroyed,
            day(10, 13),
            Some(41),
            Some(1900),
            true,
            None,
            vec![],
        ),
    ]
}

impl AppState {
    /// Called when navigating to `Tab::Sandboxes`. Always refreshes on re-entry
    /// (unless already loading) so paired hosts (whose relay does not forward
    /// `ChangeTopic::Sandboxes`) and local workspaces whose agent process stopped
    /// (`Workbench`/`Context` change only) pick up fresh capacity and `can_resume`.
    pub fn enter_sandboxes_dashboard(&mut self, reentered: bool) {
        self.ensure_hosts_loaded();
        if self.conn == ConnState::Demo {
            self.ensure_sandboxes_dashboard_loaded();
            return;
        }
        if self.conn != ConnState::Live || self.sandboxes.dashboard.loading() {
            return;
        }
        if !self.sandboxes.dashboard.loaded
            || reentered
            || self.sandboxes.dashboard.host.selected().is_some()
        {
            self.request_sandboxes_dashboard();
        }
    }

    /// Load settings and full workspace list (including destroyed) for the
    /// dashboard's currently selected host.
    pub fn ensure_sandboxes_dashboard_loaded(&mut self) {
        self.ensure_hosts_loaded();
        if self.conn == ConnState::Demo {
            if !self.sandboxes.dashboard.loaded {
                let list = demo_dashboard_sandboxes();
                for ws in &list {
                    self.sandboxes.upsert_workspace(ws.clone());
                }
                self.sandboxes.dashboard.settings = Some(demo_settings_view(true, true, 2, 3));
                self.sandboxes.dashboard.sandboxes = Some(list);
                self.sandboxes.dashboard.loaded = true;
            }
            return;
        }
        if self.conn != ConnState::Live
            || self.sandboxes.dashboard.loaded
            || self.sandboxes.dashboard.loading()
        {
            return;
        }
        self.request_sandboxes_dashboard();
    }

    pub fn refresh_sandboxes_dashboard(&mut self) {
        if self.conn == ConnState::Demo {
            self.sandboxes.dashboard.loaded = false;
            self.ensure_sandboxes_dashboard_loaded();
            return;
        }
        if self.conn != ConnState::Live {
            return;
        }
        self.sandboxes.dashboard.loaded = false;
        self.request_sandboxes_dashboard();
    }

    fn request_sandboxes_dashboard(&mut self) {
        let Some(net) = &self.net else { return };
        self.sandboxes.dashboard.host.refence();
        self.sandboxes.dashboard.loading_settings = true;
        self.sandboxes.dashboard.loading_list = true;
        self.sandboxes.dashboard.settings_error = None;
        self.sandboxes.dashboard.list_error = None;
        net.send(NetCommand::HttpGet {
            id: self.sandboxes.dashboard.host.fence("sandbox_dash:settings"),
            path: self.sandboxes.dashboard.host.path("/api/settings/sandboxes"),
        });
        net.send(NetCommand::HttpGet {
            id: self.sandboxes.dashboard.host.fence("sandbox_dash:list"),
            path: self.sandboxes.dashboard.host.path("/api/sandboxes?include_destroyed=true"),
        });
    }

    /// Fallback workspaces already known in memory for the dashboard's selected
    /// host when `/api/sandboxes` could not be loaded.
    pub fn cached_dashboard_workspaces(&self) -> Vec<SandboxWorkspace> {
        let host = self.sandboxes.dashboard.host.selected();
        self.sandboxes
            .workspaces
            .values()
            .filter(|ws| ws.host.as_deref() == host)
            .cloned()
            .collect()
    }

    /// Switch the Sandboxes dashboard to another connected host (`None` = this host).
    pub fn select_sandboxes_dashboard_host(&mut self, host: Option<String>) {
        if !self.sandboxes.dashboard.host.select(host) {
            return;
        }
        self.sandboxes.dashboard.settings = None;
        self.sandboxes.dashboard.sandboxes = None;
        self.sandboxes.dashboard.loading_settings = false;
        self.sandboxes.dashboard.loading_list = false;
        self.sandboxes.dashboard.loaded = false;
        self.sandboxes.dashboard.settings_error = None;
        self.sandboxes.dashboard.list_error = None;
        self.sandboxes.dashboard.project_filter = None;
        self.sandboxes.dashboard.project_combo.close();
        self.sandboxes.dashboard.hovered_day = None;
        self.ensure_sandboxes_dashboard_loaded();
    }

    pub fn set_sandboxes_dashboard_range(&mut self, range: SandboxDashboardRange) {
        if self.sandboxes.dashboard.range != range {
            self.sandboxes.dashboard.range = range;
            self.sandboxes.dashboard.hovered_day = None;
        }
    }

    pub fn set_sandboxes_dashboard_project(&mut self, project_id: Option<String>) {
        let next = project_id.filter(|id| !id.is_empty());
        if self.sandboxes.dashboard.project_filter != next {
            self.sandboxes.dashboard.project_filter = next;
            self.sandboxes.dashboard.hovered_day = None;
        }
    }

    pub fn set_sandboxes_dashboard_status(&mut self, filter: SandboxStatusFilter) {
        self.sandboxes.dashboard.status_filter = filter;
    }

    /// Open `Settings › Experimental › Sandboxes` pinned to the dashboard's
    /// currently selected host (provider configuration stays in Settings).
    pub fn open_sandbox_settings_from_dashboard(&mut self) {
        let host = self.sandboxes.dashboard.host.selected().map(str::to_owned);
        self.open_settings(SettingsSection::Sandboxes);
        if self.settings.host.selected() != host.as_deref() {
            self.settings_choose_host(host);
        }
    }

    pub(crate) fn sandboxes_dashboard_on_hosts(&mut self, peers: &[PeerHost]) {
        if self.sandboxes.dashboard.host.observe(peers) {
            self.sandboxes.dashboard.settings = None;
            self.sandboxes.dashboard.sandboxes = None;
            self.sandboxes.dashboard.loading_settings = false;
            self.sandboxes.dashboard.loading_list = false;
            self.sandboxes.dashboard.loaded = false;
            self.sandboxes.dashboard.settings_error = None;
            self.sandboxes.dashboard.list_error = None;
            self.sandboxes.dashboard.project_filter = None;
            self.sandboxes.dashboard.hovered_day = None;
            if self.tab == Tab::Sandboxes {
                self.ensure_sandboxes_dashboard_loaded();
            }
        }
    }

    pub(crate) fn sandboxes_dashboard_on_connected(&mut self) {
        self.sandboxes.dashboard.host.refence();
        self.sandboxes.dashboard.loading_settings = false;
        self.sandboxes.dashboard.loading_list = false;
        self.sandboxes.dashboard.loaded = false;
        if self.tab == Tab::Sandboxes {
            self.ensure_sandboxes_dashboard_loaded();
        }
    }

    pub(crate) fn sandboxes_dashboard_on_disconnected(&mut self) {
        self.sandboxes.dashboard.host.refence();
        self.sandboxes.dashboard.loading_settings = false;
        self.sandboxes.dashboard.loading_list = false;
    }

    /// Mirror a live `SandboxWorkspace` update into the dashboard's list when it
    /// belongs to the dashboard's selected host, and keep cached `settings.active_count`
    /// in sync with the complete list.
    pub(crate) fn sandboxes_dashboard_mirror_workspace(&mut self, ws: &SandboxWorkspace) {
        if ws.host.as_deref() != self.sandboxes.dashboard.host.selected() {
            return;
        }
        let Some(list) = self.sandboxes.dashboard.sandboxes.as_mut() else {
            return;
        };
        if let Some(existing) = list.iter_mut().find(|item| item.id == ws.id) {
            *existing = ws.clone();
        } else {
            list.insert(0, ws.clone());
        }
        let active = list.iter().filter(|item| is_active_sandbox(item)).count() as u32;
        if let Some(settings) = self.sandboxes.dashboard.settings.as_mut() {
            settings.active_count = active;
        }
    }

    /// Handle fenced `sandbox_dash:*` HTTP replies.
    pub(crate) fn on_sandbox_dashboard_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(base) = self.sandboxes.dashboard.host.admit(id) else {
            return;
        };
        let rest = base.strip_prefix("sandbox_dash:").unwrap_or(base);
        let is_local = self.sandboxes.dashboard.host.selected().is_none();

        if rest == "settings" {
            self.sandboxes.dashboard.loading_settings = false;
            if ok
                && let Some(view) =
                    result.and_then(|v| serde_json::from_value::<SandboxSettingsView>(v).ok())
            {
                if is_local {
                    if !view.supported || !view.settings.enabled {
                        self.latch_active_sandbox_launch();
                    }
                    self.sandboxes.local_settings = Some(view.clone());
                }
                self.sandboxes.dashboard.settings = Some(view);
                self.sandboxes.dashboard.settings_error = None;
            } else {
                self.sandboxes.dashboard.settings = None;
                self.sandboxes.dashboard.settings_error =
                    Some(error.unwrap_or_else(|| {
                        "Could not load sandbox settings from this host.".into()
                    }));
            }
            if !self.sandboxes.dashboard.loading_list {
                self.sandboxes.dashboard.loaded = true;
            }
            return;
        }

        if rest == "list" {
            self.sandboxes.dashboard.loading_list = false;
            if ok
                && let Some(list) = result
                    .and_then(|v| serde_json::from_value::<SandboxList>(v).ok())
                    .map(|l| l.sandboxes)
            {
                for ws in &list {
                    self.sandboxes.upsert_workspace(ws.clone());
                }
                self.sandboxes.dashboard.sandboxes = Some(list);
                self.sandboxes.dashboard.list_error = None;
            } else {
                self.sandboxes.dashboard.list_error = Some(
                    error.unwrap_or_else(|| "Could not load sandboxes from this host.".into()),
                );
            }
            if !self.sandboxes.dashboard.loading_settings {
                self.sandboxes.dashboard.loaded = true;
            }
        }
    }
}
