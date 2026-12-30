//! Standalone Sandboxes dashboard (`Tab::Sandboxes`), built in the same visual
//! language as [`super::usage`]: per-host picker, capacity & health cards,
//! range-scoped launch & readiness stats, daily launches chart stacked by
//! harness, project/status/search filters, and a workspace list reusing all
//! existing sandbox management actions.
//!
//! Provider configuration stays in Settings › Experimental › Sandboxes. No
//! estimated cost or runtime is shown.

use patterm_protocol::sandboxes::{
    SandboxSettingsView, SandboxSourceKind, SandboxState, SandboxWorkspace,
};
use rune::{Color, El, ScrollSpec, TextEdit, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Kit, Placement, TextInput};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, ty};
use crate::state::harness_names::short_harness_label;
use crate::state::hosts::HostList;
use crate::state::sandboxes::{sandbox_phase_label, sandbox_state_label, source_kind_label};
use crate::state::sandboxes_dashboard::{
    SandboxDashboardMetrics, SandboxDashboardRange, SandboxDashboardState, SandboxStatusFilter,
    cleanup_unverified, compute_dashboard_metrics, dashboard_project_options,
    filter_dashboard_workspaces, format_duration_secs, has_workspace_error, launch_chart_ticks,
    ready_duration_secs, workspace_project_name,
};
use crate::state::usage::{ago_label, day_label, series_color};
use crate::state::{AppState, ConnState};
use crate::views::host_picker;

/// Matches `Usage`: 704px centred measure including horizontal padding.
const CONTENT_MAX_W: f32 = 704.0;
const CHART_H: f32 = 180.0;
const PLOT_H: f32 = CHART_H - 18.0;
const AXIS_W: f32 = 36.0;
const SUBTITLE: &str = "Active capacity, readiness, cleanup health, and Sprites workspaces.";

pub fn header_subtitle(_s: &AppState) -> Option<&'static str> {
    Some(SUBTITLE)
}

pub fn host_picker(s: &AppState, k: &Kit, layer: &mut Vec<El>, mobile: bool) -> Option<El> {
    let choose = |st: &mut AppState, host, tx: &mut rune::Tx| {
        tx.instant();
        st.select_sandboxes_dashboard_host(host);
    };
    host_picker::host_picker(
        "sandboxes-dash-host",
        s,
        HostList::Connected,
        &s.sandboxes.dashboard.host,
        |st: &mut AppState| &mut st.sandboxes.dashboard.host,
        choose,
        k,
        layer,
        mobile.then(|| s.sheet_bottom_inset()),
    )
}

pub fn header_actions(s: &AppState, k: &Kit, layer: &mut Vec<El>, mobile: bool) -> Vec<El> {
    let mut actions = Vec::new();
    if let Some(picker) = host_picker(s, k, layer, mobile) {
        actions.push(picker);
    }
    let loading = s.sandboxes.dashboard.loading();
    actions.push(
        forms::xs_ghost_button(
            if loading { "Refreshing…" } else { "Refresh" },
            |st: &mut AppState| st.refresh_sandboxes_dashboard(),
            k,
        )
        .key("sandboxes-dash-refresh"),
    );
    actions.push(
        forms::xs_secondary_button(
            "Settings",
            false,
            |st: &mut AppState| st.open_sandbox_settings_from_dashboard(),
            k,
        )
        .key("sandboxes-dash-settings"),
    );
    actions
}

fn stat_value_font() -> TextStyle {
    TextStyle::new(20.0, 600.0).lh(28.0)
}

fn big_figure_font() -> TextStyle {
    TextStyle::new(24.0, 600.0).lh(32.0)
}

pub fn view(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let dash = &s.sandboxes.dashboard;
    let mut content = col()
        .key("sandboxes-dash-content")
        .w_full()
        .min_w(0.0)
        .max_w(CONTENT_MAX_W)
        .gap(28.0)
        .px(if mobile { 12.0 } else { 16.0 })
        .pt(16.0)
        .pb(40.0);

    if let Some(err) = dash.error_message() {
        content = content.child(components::error_banner(&err).key("sandboxes-dash-error"));
    }

    if let Some(view) = dash.settings.as_ref()
        && let Some(notice) = host_status_notice(view, k)
    {
        content = content.child(notice);
    }

    let initial_loading = dash.sandboxes.is_none()
        && dash.settings.is_none()
        && dash.error_message().is_none()
        && (dash.loading() || s.conn != ConnState::Live);

    if initial_loading {
        content = content.child(components::empty_state(
            "sandboxes-dash-loading",
            if s.conn == ConnState::Live {
                "Loading sandboxes…"
            } else {
                "No sandboxes yet"
            },
            Some(
                "Active workspaces, launch history, and cleanup status appear once this host responds."
                    .into(),
            ),
            false,
        ));
    } else {
        let now = dash.now();
        let metrics = compute_dashboard_metrics(
            dash.sandboxes.as_deref(),
            dash.settings.as_ref(),
            dash.range,
            dash.project_filter.as_deref(),
            now,
        );
        content = content.child(overview_section(dash, &metrics, mobile));
        if let Some(workspaces) = dash.sandboxes.as_deref() {
            content = content
                .child(activity_section(s, &metrics, mobile))
                .child(workspaces_section(s, workspaces, k, mobile, layer));
        } else if dash.loading_list {
            content = content.child(components::empty_state(
                "sandboxes-dash-loading",
                "Loading sandboxes…",
                Some(
                    "Active workspaces, launch history, and cleanup status appear once this host responds."
                        .into(),
                ),
                false,
            ));
        } else {
            let cached = s.cached_dashboard_workspaces();
            if cached.is_empty() {
                content = content.child(
                    row()
                        .key("sandboxes-dash-list-unavailable")
                        .w_full()
                        .min_w(0.0)
                        .padding(14.0)
                        .gap(10.0)
                        .center_y()
                        .flex_wrap()
                        .radius(r::LG)
                        .border(1.0, c.border_shell)
                        .child(
                            text("Workspace list unavailable from this host.")
                                .font(ty::caption())
                                .color(c.text_muted)
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap(),
                        )
                        .child(forms::xs_secondary_button(
                            "Retry",
                            false,
                            |st: &mut AppState| st.refresh_sandboxes_dashboard(),
                            k,
                        )),
                );
            } else {
                content = content
                    .child(
                        row()
                            .key("sandboxes-dash-list-cached-notice")
                            .role("status")
                            .w_full()
                            .min_w(0.0)
                            .padding(12.0)
                            .gap(10.0)
                            .center_y()
                            .flex_wrap()
                            .radius(r::LG)
                            .fill(c.muted.alpha(0.28))
                            .border(1.0, c.border_shell)
                            .child(
                                text("Live workspace list is unavailable; showing workspaces already loaded in this session.")
                                    .font(ty::caption())
                                    .color(c.text_soft)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .wrap(),
                            )
                            .child(forms::xs_secondary_button(
                                "Retry",
                                false,
                                |st: &mut AppState| st.refresh_sandboxes_dashboard(),
                                k,
                            )),
                    )
                    .child(workspaces_section(s, &cached, k, mobile, layer));
            }
        }
    }

    col()
        .key("sandboxes-dash-page")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .children(mobile.then(|| mobile_header(s, k, layer)))
        .child(
            col()
                .key("sandboxes-dash-scroll")
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .key("sandboxes-dash-column")
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .child(content),
                ),
        )
}

fn mobile_header(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let picker = host_picker(s, k, layer, true);
    row()
        .key("sandboxes-dash-header")
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(8.0)
        .gap(6.0)
        .center_y()
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(super::mobile_back_btn())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text("Sandboxes").font(ty::compact_125()).color(c.primary).single_line())
                .child(
                    text(SUBTITLE).font(ty::meta_11()).color(c.text_muted).min_w(0.0).truncate(),
                ),
        )
        .children(picker)
        .child(
            forms::xs_ghost_button(
                "Settings",
                |st: &mut AppState| st.open_sandbox_settings_from_dashboard(),
                k,
            )
            .key("sandboxes-dash-mobile-settings"),
        )
}

fn caption(label: &str) -> El {
    text(label.to_owned())
        .font(ty::caption())
        .color(ds::c().text_muted)
        .single_line()
}

fn footnote(body: String, color: Color) -> El {
    text(body).font(ty::meta_11()).color(color).min_w(0.0).wrap()
}

fn pill(key: String, label: &str, active: bool, on: impl Fn(&mut AppState) + 'static) -> El {
    let c = ds::c();
    let fill = if active {
        c.chip_bg
    } else {
        Color::TRANSPARENT
    };
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .checked(active)
        .focusable(true)
        .h(28.0)
        .px(12.0)
        .radius(r::FULL)
        .center()
        .fill(fill)
        .hover_fill(if active { fill } else { c.row_hover })
        .border(
            1.0,
            if active {
                c.border_strong
            } else {
                c.border_shell
            },
        )
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            on(st);
        })
        .child(
            text(label.to_owned())
                .font(ty::caption())
                .color(if active { c.primary } else { c.text_muted })
                .single_line(),
        )
}

fn grid(cells: Vec<El>, cols: usize, gap_x: f32, gap_y: f32) -> El {
    let cols = cols.max(1);
    let mut rows = Vec::new();
    let mut cells = cells.into_iter().peekable();
    while cells.peek().is_some() {
        let chunk: Vec<El> = cells.by_ref().take(cols).collect();
        let pad = cols - chunk.len();
        rows.push(
            row()
                .w_full()
                .min_w(0.0)
                .gap(gap_x)
                .children(chunk)
                .children((0..pad).map(|_| el().grow(1.0).min_w(0.0))),
        );
    }
    col().w_full().min_w(0.0).gap(gap_y).children(rows)
}

fn stat_cell(label: &str, value: String, note: Option<String>) -> El {
    let c = ds::c();
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(label.to_owned()).font(ty::meta_11()).color(c.text_muted).single_line())
        .child(
            text(value)
                .font(stat_value_font())
                .color(c.primary)
                .font_features([(*b"tnum", 1)])
                .single_line(),
        )
        .children(note.map(|n| text(n).font(ty::meta_11()).color(c.text_muted_80).wrap()))
}

// ---------------------------------------------------------------------------
// Host status notice (provider setup stays in Settings)
// ---------------------------------------------------------------------------

fn host_status_notice(view: &SandboxSettingsView, k: &Kit) -> Option<El> {
    let c = ds::c();
    if !view.supported {
        let msg = view
            .unsupported_reason
            .as_deref()
            .filter(|r| !r.trim().is_empty())
            .unwrap_or("This host does not support Sprites sandboxes.");
        return Some(
            row()
                .key("sandboxes-dash-unsupported")
                .role("status")
                .w_full()
                .min_w(0.0)
                .padding(12.0)
                .gap(10.0)
                .center_y()
                .radius(r::LG)
                .fill(c.warning.alpha(0.10))
                .border(1.0, c.warning.alpha(0.35))
                .child(
                    text(msg.to_owned())
                        .font(ty::caption())
                        .color(c.warning)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                ),
        );
    }
    if view.can_launch_new {
        return None;
    }
    let msg = if !view.settings.enabled {
        "New Sprites sandboxes are turned off on this host. Existing workspaces remain accessible below."
    } else if !view.token_configured {
        "Sprites API token is not configured on this host yet. Configure credentials in Settings to launch new sandboxes."
    } else {
        "The saved Sprites API token could not be decrypted on this host. Re-enter it in Settings to resume launching."
    };
    Some(
        row()
            .key("sandboxes-dash-optin-notice")
            .role("status")
            .w_full()
            .min_w(0.0)
            .padding(12.0)
            .gap(10.0)
            .center_y()
            .flex_wrap()
            .radius(r::LG)
            .fill(c.muted.alpha(0.28))
            .border(1.0, c.border_shell)
            .child(text(msg).font(ty::caption()).color(c.text_soft).grow(1.0).min_w(0.0).wrap())
            .child(forms::xs_secondary_button(
                "Configure in Settings",
                false,
                |st: &mut AppState| st.open_sandbox_settings_from_dashboard(),
                k,
            )),
    )
}

// ---------------------------------------------------------------------------
// Capacity & health overview card (Usage quota-card style)
// ---------------------------------------------------------------------------

fn overview_section(
    dash: &SandboxDashboardState,
    metrics: &SandboxDashboardMetrics,
    mobile: bool,
) -> El {
    let c = ds::c();
    let settings = dash.settings.as_ref();
    let list_available = dash.sandboxes.is_some() && dash.list_error.is_none();

    let (ratio, cap_text, cap_bar) = match (metrics.active_count, metrics.max_concurrent) {
        (Some(active), Some(max)) => {
            let r = (f64::from(active) / f64::from(max.max(1))).clamp(0.0, 1.0);
            let (text_col, bar_col) = if r >= 0.90 {
                (c.danger, c.danger)
            } else if r >= 0.75 {
                (c.warning, c.warning)
            } else {
                (c.primary, c.primary.alpha(0.5))
            };
            (r, text_col, bar_col)
        }
        (Some(_), None) => (0.0, c.primary, c.primary.alpha(0.35)),
        (None, _) => (0.0, c.text_muted, c.primary.alpha(0.35)),
    };

    let capacity_status_label = match settings {
        Some(v) if !v.supported => "Unsupported",
        Some(v) if v.can_launch_new => "Opted in",
        Some(v) if v.settings.enabled => "Token needed",
        Some(_) => "New launches off",
        None if dash.loading_settings => "Loading…",
        None => "Capacity unavailable",
    };

    let (capacity_figure, capacity_suffix) = match (metrics.active_count, metrics.max_concurrent) {
        (Some(active), Some(max)) => (format!("{active} / {max}"), Some("active")),
        (Some(active), None) => (active.to_string(), Some("active · limit unavailable")),
        (None, _) => ("Unavailable".to_owned(), None),
    };

    let capacity_footnote = if list_available {
        let mut parts = vec![format!("{} ready", metrics.ready_count)];
        if metrics.ready_error_count > 0 {
            parts.push(format!("{} destroy failed", metrics.ready_error_count));
        }
        if metrics.provisioning_count > 0 {
            parts.push(format!("{} provisioning", metrics.provisioning_count));
        }
        parts.push(format!("{} recorded", metrics.total_workspaces));
        if metrics.max_concurrent.is_none() {
            parts.push("concurrency limit unavailable".to_owned());
        }
        parts.join(" · ")
    } else if dash.loading_list {
        if metrics.max_concurrent.is_none() {
            "Loading sandbox list and host settings…".to_owned()
        } else {
            "Loading sandbox workspaces…".to_owned()
        }
    } else if metrics.max_concurrent.is_none() {
        "Host sandbox settings and workspace list are unavailable.".to_owned()
    } else {
        "Workspace list unavailable from this host.".to_owned()
    };

    let capacity_tile = col()
        .key("sandboxes-dash-capacity")
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(r::LG)
        .border(1.0, c.border_shell)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(caption("Active / Concurrency"))
                .child(spacer())
                .child(caption(capacity_status_label)),
        )
        .child(
            row()
                .gap(6.0)
                .items_end()
                .flex_wrap()
                .child(
                    text(capacity_figure)
                        .key("sandboxes-dash-capacity-value")
                        .font(big_figure_font())
                        .color(cap_text)
                        .font_features([(*b"tnum", 1)])
                        .single_line(),
                )
                .children(capacity_suffix.map(|suffix| {
                    text(suffix).font(ty::caption()).color(c.text_muted).single_line().pb(5.0)
                })),
        )
        .child(
            row()
                .w_full()
                .h(4.0)
                .radius(r::FULL)
                .clip_soft(0.0)
                .fill(c.chip_bg)
                .child(el().w_frac(ratio as f32).h_full().radius(r::FULL).fill(cap_bar)),
        )
        .child(footnote(capacity_footnote, c.text_muted_80));

    let attention_unavailable =
        !list_available && (dash.sandboxes.is_none() || metrics.attention_count == 0);
    let attention_color = if attention_unavailable {
        c.text_muted
    } else if metrics.failed_total > 0 {
        c.danger
    } else if metrics.attention_count > 0 {
        c.warning
    } else {
        c.primary
    };
    let attention_summary = if attention_unavailable {
        if dash.loading_list {
            "Loading workspace list from this host…".to_owned()
        } else {
            "Workspace list unavailable; failure and cleanup status cannot be verified.".to_owned()
        }
    } else if metrics.attention_count == 0 {
        "No failures, unverified cleanups, or archived prompts.".to_owned()
    } else {
        let mut parts = Vec::new();
        if metrics.failed_total > 0 {
            parts.push(format!("{} failed", metrics.failed_total));
        }
        if metrics.unverified_cleanup_total > 0 {
            parts.push(format!("{} cleanup unverified", metrics.unverified_cleanup_total));
        }
        if metrics.archived_prompts_total > 0 {
            parts.push(format!("{} with saved prompts", metrics.archived_prompts_total));
        }
        if !list_available {
            parts.push("list refresh failed".to_owned());
        }
        parts.join(" · ")
    };

    let mut attention_head = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(caption("Failures & cleanup"))
        .child(spacer());
    if !attention_unavailable && metrics.attention_count > 0 {
        attention_head = attention_head.child(
            row()
                .key("sandboxes-dash-filter-attention")
                .role("button")
                .label("Filter workspaces needing attention")
                .focusable(true)
                .px(8.0)
                .py(2.0)
                .radius(r::FULL)
                .fill(c.warning.alpha(0.14))
                .hover_brightness(1.1)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.set_sandboxes_dashboard_status(SandboxStatusFilter::Attention);
                })
                .child(text("Review").font(ty::meta_11()).color(c.warning).single_line()),
        );
    }

    let attention_value = if attention_unavailable {
        "Unavailable".to_owned()
    } else if metrics.attention_count == 0 {
        "All clear".to_owned()
    } else {
        metrics.attention_count.to_string()
    };

    let attention_tile = col()
        .key("sandboxes-dash-attention")
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(r::LG)
        .border(
            1.0,
            if !attention_unavailable && metrics.attention_count > 0 {
                attention_color.alpha(0.40)
            } else {
                c.border_shell
            },
        )
        .child(attention_head)
        .child(
            row()
                .gap(6.0)
                .items_end()
                .child(
                    text(attention_value)
                        .key("sandboxes-dash-attention-value")
                        .font(big_figure_font())
                        .color(attention_color)
                        .font_features([(*b"tnum", 1)])
                        .single_line(),
                )
                .children((!attention_unavailable && metrics.attention_count > 0).then(|| {
                    text("needing attention")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line()
                        .pb(5.0)
                })),
        )
        .child(footnote(attention_summary, c.text_muted_80));

    let tiles = grid(
        vec![capacity_tile, attention_tile],
        if mobile { 1 } else { 2 },
        8.0,
        8.0,
    );
    col()
        .key("sandboxes-dash-overview")
        .label("Capacity and health")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(caption("Capacity & health"))
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .padding(16.0)
                .gap(12.0)
                .radius(r::XL)
                .fill(c.tool_cmd_bg)
                .border(1.0, c.border_shell)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::CUBE, 14.0).color(c.primary))
                        .child(
                            text(
                                settings
                                    .map(|v| v.provider_label.clone())
                                    .unwrap_or_else(|| "Sprites".into()),
                            )
                            .font(ty::ui_control())
                            .color(c.primary)
                            .single_line(),
                        )
                        .child(spacer())
                        .child(caption("Configured in Settings")),
                )
                .child(tiles),
        )
}

// ---------------------------------------------------------------------------
// Activity, readiness & daily launches chart (Usage daily chart style)
// ---------------------------------------------------------------------------

fn range_pills(s: &AppState) -> El {
    row()
        .key("sandboxes-dash-range")
        .role("group")
        .label("Range")
        .gap(4.0)
        .center_y()
        .flex_wrap()
        .children(SandboxDashboardRange::ALL.into_iter().map(|r| {
            pill(
                format!("sandboxes-dash-range-{}", r.label()),
                r.label(),
                s.sandboxes.dashboard.range == r,
                move |st| st.set_sandboxes_dashboard_range(r),
            )
        }))
}

fn activity_section(s: &AppState, metrics: &SandboxDashboardMetrics, mobile: bool) -> El {
    let c = ds::c();
    let ready_rate = metrics
        .ready_rate_percent
        .map(|pct| format!("{pct}%"))
        .unwrap_or_else(|| "—".into());
    let ready_note = (metrics.launches_in_range > 0).then(|| {
        format!(
            "{} of {} reached ready",
            metrics.reached_ready_count, metrics.launches_in_range
        )
    });
    let median_ready = metrics
        .median_ready_secs
        .map(format_duration_secs)
        .unwrap_or_else(|| "—".into());
    let failures_value = format!("{} / {}", metrics.failed_in_range, metrics.unverified_in_range);

    let cells = vec![
        stat_cell("Launches", metrics.launches_in_range.to_string(), None),
        stat_cell("Readiness", ready_rate, ready_note),
        stat_cell("Median time to ready", median_ready, None),
        stat_cell("Failed / unverified", failures_value, None),
    ];

    let head = if mobile {
        col()
            .key("sandboxes-dash-activity-head")
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .pb(12.0)
            .child(caption("Launches & readiness"))
            .child(range_pills(s))
    } else {
        row()
            .key("sandboxes-dash-activity-head")
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .pb(12.0)
            .center_y()
            .child(caption("Launches & readiness"))
            .child(spacer())
            .child(range_pills(s))
    };

    let mut section = col()
        .key("sandboxes-dash-activity")
        .label("Launches and readiness")
        .w_full()
        .min_w(0.0)
        .child(head)
        .child(grid(cells, if mobile { 2 } else { 4 }, 20.0, 14.0).key("sandboxes-dash-summary"))
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .pt(8.0)
                .child(footnote(
                    "Counts, UTC day boundaries, and time to ready come from persisted sandbox lifecycle records on this host. Provider billing and runtime estimates are not reported here."
                        .into(),
                    c.text_muted_80,
                )),
        );

    if metrics.daily_columns.len() > 1 {
        section = section.child(daily_launches_chart(s, metrics, mobile));
    }
    section
}

fn daily_launches_chart(s: &AppState, metrics: &SandboxDashboardMetrics, mobile: bool) -> El {
    let c = ds::c();
    let columns = &metrics.daily_columns;
    let series = &metrics.chart_series;
    let max = columns.iter().map(|d| d.total).max().unwrap_or(0);
    let ticks = launch_chart_ticks(max);
    let scale = f64::from(ticks.last().copied().unwrap_or(1).max(1));
    let hovered = s.sandboxes.dashboard.hovered_day.filter(|i| *i < columns.len());

    let legend = (!series.is_empty()).then(|| {
        row()
            .key("sandboxes-dash-legend")
            .min_w(0.0)
            .flex_wrap()
            .gaps(4.0, 14.0)
            .children(series.iter().map(|h| {
                row()
                    .key(format!("sandboxes-dash-legend-{h}"))
                    .gap(6.0)
                    .center_y()
                    .child(el().w(8.0).h(8.0).radius(2.0).fill(series_color(h)))
                    .child(caption(short_harness_label(h)))
            }))
    });

    let n = columns.len().max(1);
    let gap = if n > 45 { 1.0 } else { 2.0 };
    let bars = columns.iter().enumerate().map(|(i, day)| {
        let count = day.segments.len();
        let segments = day.segments.iter().enumerate().rev().map(|(j, (h, v))| {
            let full = (f64::from(*v) / scale) as f32 * PLOT_H;
            let height = (full - if j > 0 { 2.0 } else { 0.0 }).max(2.0);
            let top = j + 1 == count;
            let round = 4.0_f32.min(height / 2.0);
            el().key(format!("sandboxes-dash-seg-{i}-{h}"))
                .w_full()
                .max_w(28.0)
                .h(height)
                .mb(if j > 0 { 2.0 } else { 0.0 })
                .corners(if top {
                    [round, round, 0.0, 0.0]
                } else {
                    [0.0; 4]
                })
                .fill(series_color(h))
        });
        let dim = hovered.is_some_and(|h| h != i);
        col()
            .key(format!("sandboxes-dash-bar-{i}"))
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .items_center()
            .opacity(if dim { 0.45 } else { 1.0 })
            .label(format!("{} · {} launches", day_label(&day.day, true), day.total))
            .on_hover_change(move |st: &mut AppState, inside, _| {
                if inside {
                    st.sandboxes.dashboard.hovered_day = Some(i);
                } else if st.sandboxes.dashboard.hovered_day == Some(i) {
                    st.sandboxes.dashboard.hovered_day = None;
                }
            })
            .child(spacer())
            .children(segments)
    });

    let mut plot = row().key("sandboxes-dash-plot").grow(1.0).min_w(0.0).h(PLOT_H).gap(gap);
    for t in &ticks {
        let y = PLOT_H - (f64::from(*t) / scale) as f32 * PLOT_H;
        plot = plot.child(
            el().pin(Some(0.0), Some(y.min(PLOT_H - 1.0)), Some(0.0), None)
                .h(1.0)
                .fill(c.border_shell),
        );
    }
    let plot = plot.children(bars);

    let axis = col().w(AXIS_W).h(PLOT_H).children(ticks.iter().map(|t| {
        let y = PLOT_H - (f64::from(*t) / scale) as f32 * PLOT_H;
        el().pin(None, Some(y - 6.5), Some(6.0), None).child(
            text(t.to_string())
                .font(ty::micro())
                .color(c.text_muted)
                .font_features([(*b"tnum", 1)])
                .single_line(),
        )
    }));

    let day_text = |i: usize| {
        text(day_label(&columns[i].day, false))
            .font(ty::micro())
            .color(c.text_muted)
            .single_line()
    };
    let x_labels = if n <= 7 {
        row().w_full().min_w(0.0).gap(gap).children(
            (0..columns.len()).map(|i| row().grow(1.0).min_w(0.0).center().child(day_text(i))),
        )
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .child(day_text(0))
            .child(spacer())
            .child(day_text((n - 1) / 2))
            .child(spacer())
            .child(day_text(n - 1))
    };

    let tooltip = hovered.and_then(|i| columns.get(i)).map(|day| {
        let flip = hovered.is_some_and(|i| i * 2 >= n);
        let figure = |label: El, value: String| {
            row()
                .w_full()
                .min_w(0.0)
                .gap(16.0)
                .center_y()
                .child(label)
                .child(spacer())
                .child(
                    text(value)
                        .font(ty::caption())
                        .color(c.primary)
                        .font_features([(*b"tnum", 1)])
                        .single_line(),
                )
        };
        col()
            .key("sandboxes-dash-tooltip")
            .pin(
                (!flip).then_some(AXIS_W + 10.0),
                Some(24.0),
                flip.then_some(10.0),
                None,
            )
            .min_w(150.0)
            .px(10.0)
            .py(8.0)
            .gap(2.0)
            .radius(r::MD)
            .fill(c.popover)
            .border(1.0, Color::WHITE.alpha(0.10))
            .shadow(10.0, 15.0, Color::BLACK.alpha(0.25))
            .hover_passes_below()
            .child(
                text(format!("{} UTC", day_label(&day.day, true)))
                    .font(ty::compact())
                    .color(c.primary)
                    .single_line()
                    .pb(2.0),
            )
            .children(day.segments.iter().rev().map(|(h, v)| {
                figure(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(el().w(8.0).h(8.0).radius(2.0).fill(series_color(h)))
                        .child(caption(short_harness_label(h))),
                    v.to_string(),
                )
            }))
            .child(figure(caption("Launches"), day.total.to_string()))
    });

    let chart_title = if metrics.chart_clipped_to_90_days {
        "Daily launches by harness · last 90 days (UTC)"
    } else {
        "Daily launches by harness (UTC)"
    };
    let chart_header = if mobile {
        col()
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .child(
                text(chart_title)
                    .key("sandboxes-dash-chart-title")
                    .font(ty::meta_11())
                    .color(c.text_muted)
                    .min_w(0.0)
                    .wrap(),
            )
            .children(legend)
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .center_y()
            .child(
                text(chart_title)
                    .key("sandboxes-dash-chart-title")
                    .font(ty::meta_11())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(spacer())
            .children(legend)
    };

    col()
        .key("sandboxes-dash-chart")
        .w_full()
        .min_w(0.0)
        .pt(20.0)
        .gap(8.0)
        .child(chart_header)
        .children(metrics.chart_clipped_to_90_days.then(|| {
            footnote(
                "Showing the last 90 UTC days; summary totals above include all recorded launches."
                    .into(),
                c.text_muted_80,
            )
            .key("sandboxes-dash-chart-clipped")
        }))
        .child(
            col()
                .key("sandboxes-dash-plot-wrap")
                .w_full()
                .min_w(0.0)
                .h(CHART_H + 4.0)
                .pt(4.0)
                .gap(0.0)
                .child(row().w_full().min_w(0.0).child(axis).child(plot))
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .h(CHART_H - PLOT_H)
                        .pl(AXIS_W)
                        .items_end()
                        .child(x_labels),
                )
                .children(tooltip),
        )
}

// ---------------------------------------------------------------------------
// Searchable, project-filtered workspace list reusing existing actions
// ---------------------------------------------------------------------------

fn workspaces_section(
    s: &AppState,
    workspaces: &[SandboxWorkspace],
    k: &Kit,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let dash = &s.sandboxes.dashboard;
    let now = dash.now();

    let project_options = dashboard_project_options(workspaces, &s.projects);
    let selected_project = dash.project_filter.as_deref().unwrap_or("");
    let project_picker = components::searchable_select(
        "sandboxes-dash-project",
        &dash.project_combo,
        &project_options,
        |st: &mut AppState| &mut st.sandboxes.dashboard.project_combo,
        Some(selected_project),
        "Project",
        "Filter by project…",
        240.0,
        Placement::BottomEnd,
        None,
        None,
        |st: &mut AppState, val: &str, _: &mut rune::Tx| {
            st.set_sandboxes_dashboard_project((!val.is_empty()).then(|| val.to_owned()));
        },
        k,
        layer,
        mobile.then(|| s.sheet_bottom_inset()),
    );

    let search_input = TextInput::new(&dash.search)
        .placeholder("Search sprites, projects, branches, status…")
        .label("Search sandboxes")
        .width(None)
        .height(32.0)
        .on_edit(|st: &mut AppState| &mut st.sandboxes.dashboard.search)
        .build(k)
        .key("sandboxes-dash-search")
        .min_w(0.0);

    let filter_bar = if mobile {
        col()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .child(search_input.w_full())
            .child(project_picker)
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(search_input.grow(1.0))
            .child(el().w(200.0).child(project_picker))
    };

    let status_pills = row()
        .key("sandboxes-dash-status-filter")
        .role("group")
        .label("Status filter")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .flex_wrap()
        .children(SandboxStatusFilter::ALL.into_iter().map(|filter| {
            pill(
                format!("sandboxes-dash-status-{}", filter.label()),
                filter.label(),
                dash.status_filter == filter,
                move |st| st.set_sandboxes_dashboard_status(filter),
            )
        }));

    let filtered = filter_dashboard_workspaces(
        workspaces,
        &s.projects,
        dash.project_filter.as_deref(),
        dash.status_filter,
        &dash.search.text,
    );

    let mut list = col().key("sandboxes-dash-list").w_full().min_w(0.0).gap(8.0);
    if workspaces.is_empty() {
        list = list.child(components::empty_state(
            "sandboxes-dash-empty",
            "No sandboxes on this host yet",
            Some(
                "Launch a Claude or Codex agent with Run on: New sandbox once enabled in Settings."
                    .into(),
            ),
            false,
        ));
    } else if filtered.is_empty() {
        list = list.child(
            row()
                .key("sandboxes-dash-no-matches")
                .w_full()
                .padding(14.0)
                .gap(10.0)
                .center_y()
                .flex_wrap()
                .radius(r::LG)
                .border(1.0, c.border_shell)
                .child(
                    text("No workspaces match the current filters.")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .child(forms::xs_ghost_button(
                    "Reset filters",
                    |st: &mut AppState| {
                        st.sandboxes.dashboard.project_filter = None;
                        st.sandboxes.dashboard.status_filter = SandboxStatusFilter::All;
                        st.sandboxes.dashboard.search = TextEdit::new("");
                    },
                    k,
                )),
        );
    } else {
        for ws in &filtered {
            list = list.child(workspace_row(s, ws, now, k));
        }
    }

    col()
        .key("sandboxes-dash-workspaces")
        .label("Workspaces")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(caption("Workspaces"))
                .child(
                    Badge::new(format!("{} of {}", filtered.len(), workspaces.len()))
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                ),
        )
        .child(filter_bar)
        .child(status_pills)
        .child(list)
}

fn workspace_row(s: &AppState, ws: &SandboxWorkspace, now: i64, k: &Kit) -> El {
    let c = ds::c();
    let id = ws.id.clone();
    let project_name = workspace_project_name(ws, &s.projects);
    let pending = s.sandboxes.pending_actions.get(&ws.id).copied();
    let err = s.sandboxes.action_errors.get(&ws.id).cloned().or_else(|| ws.error.clone());

    let mut title = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            text(ws.sprite_name.clone())
                .font(ty::tool_row_medium())
                .color(c.primary)
                .min_w(0.0)
                .truncate(),
        )
        .child(state_badge(ws, k))
        .child(Badge::new(ws.harness.label()).variant(BadgeVariant::Subtle).build(k))
        .child(Badge::new(project_name).variant(BadgeVariant::Subtle).build(k));

    if let Some(branch) = &ws.assigned_branch {
        title = title.child(Badge::new(branch.as_str()).variant(BadgeVariant::Subtle).build(k));
    }
    if ws.cleanup_verified {
        title = title.child(Badge::new("Cleanup verified").variant(BadgeVariant::Subtle).build(k));
    } else if cleanup_unverified(ws) {
        title =
            title.child(Badge::new("Cleanup unverified").variant(BadgeVariant::Warning).build(k));
    }
    if ws.has_publish_request == Some(true) {
        title = title.child(Badge::new("Publish request").variant(BadgeVariant::Warning).build(k));
    } else if ws.pr_url.is_some() {
        title = title.child(Badge::new("PR opened").variant(BadgeVariant::Success).build(k));
    }
    if !ws.unsent_prompts.is_empty() {
        let count = ws.unsent_prompts.len();
        let label = if count == 1 {
            "1 unsent prompt".to_owned()
        } else {
            format!("{count} unsent prompts")
        };
        title = title.child(Badge::new(label).variant(BadgeVariant::Subtle).build(k));
    }
    if !ws.unconfirmed_prompts.is_empty() {
        let count = ws.unconfirmed_prompts.len();
        let label = if count == 1 {
            "1 unconfirmed prompt".to_owned()
        } else {
            format!("{count} unconfirmed prompts")
        };
        title = title.child(Badge::new(label).variant(BadgeVariant::Warning).build(k));
    }

    let mut meta_parts = vec![
        sandbox_phase_label(ws.phase).to_owned(),
        source_kind_label(ws.source_kind, ws.base_commit.as_deref()),
        format!("Created {}", ago_label(&ws.created_at, now)),
    ];
    if let Some(ready_secs) = ready_duration_secs(ws) {
        meta_parts.push(format!("Ready in {}", format_duration_secs(ready_secs)));
    }
    if let Some(sha) = ws.imported_commit.as_deref() {
        meta_parts.push(format!("Imported {}", crate::state::sandboxes_git::short_sha(sha)));
    }
    if let Some(sha) = ws.pushed_commit.as_deref() {
        meta_parts.push(format!("Pushed {}", crate::state::sandboxes_git::short_sha(sha)));
    }
    if let Some(ret) = &ws.last_retrieval {
        meta_parts.push(format!("Retrieved {}", ago_label(&ret.retrieved_at, now)));
    }

    let mut actions = Vec::new();
    if let Some(act) = pending {
        actions.push(text(act.label()).font(ty::caption()).color(c.text_muted).single_line());
    } else {
        let open_id = id.clone();
        actions.push(
            forms::xs_secondary_button(
                "Open",
                false,
                move |st: &mut AppState| st.sandbox_open_session(&open_id),
                k,
            )
            .key(format!("dash-sandbox-open-{id}")),
        );
        if ws.can_cancel && ws.state == SandboxState::Provisioning {
            let cid = id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Cancel",
                    false,
                    move |st: &mut AppState| st.sandbox_cancel(&cid),
                    k,
                )
                .key(format!("dash-sandbox-cancel-{id}")),
            );
        }
        if ws.can_resume && ws.state == SandboxState::Ready {
            let rid = id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Resume",
                    false,
                    move |st: &mut AppState| st.sandbox_resume(&rid),
                    k,
                )
                .key(format!("dash-sandbox-resume-{id}")),
            );
        }
        if ws.can_retrieve && ws.state == SandboxState::Ready {
            let tid = id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Retrieve",
                    false,
                    move |st: &mut AppState| st.sandbox_retrieve(&tid),
                    k,
                )
                .key(format!("dash-sandbox-retrieve-{id}")),
            );
        }
        if ws.source_kind == SandboxSourceKind::GitBundle
            && !matches!(ws.state, SandboxState::Provisioning | SandboxState::Cancelled)
            && (ws.state == SandboxState::Ready || ws.last_retrieval.is_some())
        {
            let gid = id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Git & Publish",
                    false,
                    move |st: &mut AppState| st.sandbox_open_git_modal(&gid),
                    k,
                )
                .key(format!("dash-sandbox-git-{id}")),
            );
        }
        if ws.last_retrieval.is_some() {
            let pid = id.clone();
            actions.push(
                forms::xs_ghost_button(
                    "View patch",
                    move |st: &mut AppState| st.sandbox_open_last_retrieval(&pid),
                    k,
                )
                .key(format!("dash-sandbox-patch-{id}")),
            );
        }
        if ws.can_destroy && !matches!(ws.state, SandboxState::Destroyed | SandboxState::Destroying)
        {
            let did = id.clone();
            actions.push(
                forms::xs_ghost_button(
                    "Destroy",
                    move |st: &mut AppState| st.sandbox_open_destroy(&did),
                    k,
                )
                .key(format!("dash-sandbox-destroy-{id}")),
            );
        }
    }

    let mut card = col()
        .key(format!("dash-sandbox-row-{}", ws.id))
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .py(12.0)
        .gap(6.0)
        .radius(r::LG)
        .fill(c.tool_cmd_bg)
        .border(
            1.0,
            if ws.state == SandboxState::Failed
                || (ws.state == SandboxState::Ready && has_workspace_error(ws))
            {
                c.danger.alpha(0.35)
            } else if cleanup_unverified(ws) {
                c.warning.alpha(0.35)
            } else {
                c.border_shell
            },
        )
        .child(title)
        .child(text(meta_parts.join(" · ")).font(ty::caption()).color(c.text_muted).wrap());

    if !actions.is_empty() {
        card =
            card.child(row().w_full().min_w(0.0).gap(6.0).center_y().flex_wrap().children(actions));
    }
    if let Some(err) = err {
        card = card.child(text(err).role("alert").font(ty::caption()).color(c.danger).wrap());
    }
    card
}

fn state_badge(ws: &SandboxWorkspace, k: &Kit) -> El {
    if ws.state == SandboxState::Ready && has_workspace_error(ws) {
        return Badge::new("Ready · error").variant(BadgeVariant::Warning).build(k);
    }
    let variant = match ws.state {
        SandboxState::Ready => BadgeVariant::Success,
        SandboxState::Provisioning | SandboxState::Cancelling | SandboxState::Destroying => {
            BadgeVariant::Warning
        }
        SandboxState::Failed => BadgeVariant::Danger,
        SandboxState::Cancelled | SandboxState::Destroyed => BadgeVariant::Subtle,
    };
    Badge::new(sandbox_state_label(ws.state)).variant(variant).build(k)
}
