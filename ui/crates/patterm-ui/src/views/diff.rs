//! Worktree diff viewer using `rune_kit::diff::DiffView` (Unified & Split modes).

use patterm_protocol::diffs::DiffScope;
use rune::{El, col, icon, row, spacer, text};
use rune_kit::diff::{DiffMode, DiffView};
use rune_kit::Kit;

use crate::components;
use crate::ds::{r, sz, ty};
use crate::state::{AppState, ConnState};
use crate::theme::{self, icons};

pub fn view(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let active_wt = s.selected_worktree_id.as_deref();
    let wt_branch = active_wt
        .and_then(|id| s.worktrees.iter().find(|w| w.id == id))
        .map(|w| w.branch.clone())
        .unwrap_or_else(|| "worktree".into());
    let scope_label = match s.diff_scope {
        DiffScope::Branch => "since main",
        DiffScope::Uncommitted => "uncommitted changes",
    };
    let stat_label = s.diff_summary_label.replace('-', "−");

    // Vue `WorktreeDiffDrawer.vue:11`: `h-11` (44px), `border-b border-border/60`,
    // GitBranch 14px + branch name (`font-[440]` sans) + scope label + DiffStat (mono, U+2212).
    let mut title_group = row().grow(1.0).min_w(0.0).gap(8.0).center_y();
    if mobile {
        title_group = title_group.child(super::mobile_back_btn());
    }
    title_group = title_group
        .child(icon(&icons::BRANCH, 14.0).color(c.text_muted))
        .child(
            text(wt_branch)
                .font(ty::ui_control())
                .color(c.primary)
                .shrink()
                .truncate(),
        )
        .children((!mobile).then(|| {
            text(scope_label)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line()
        }))
        .child(
            text(stat_label)
                .font(ty::mono_xs())
                .color(c.text_muted)
                .single_line(),
        );

    let scope_groove = components::diff_seg_groove([
        components::seg_button(
            "Branch",
            s.diff_scope == DiffScope::Branch,
            |st: &mut AppState| {
                st.toggle_diff_scope(DiffScope::Branch);
            },
        ),
        components::seg_button(
            if mobile { "Local" } else { "Uncommitted" },
            s.diff_scope == DiffScope::Uncommitted,
            |st: &mut AppState| {
                st.toggle_diff_scope(DiffScope::Uncommitted);
            },
        ),
    ]);

    // Vue `DiffViewOptions.vue:73-77`: icon segments (`Columns2` / `Rows2`) in `rounded-tab` groove.
    let mode_groove = components::diff_seg_groove([
        row()
            .key("diff-mode-split")
            .role("tab")
            .label("Split diff")
            .help("Split")
            .focusable(true)
            .h(24.0)
            .px(8.0)
            .radius(r::SEG)
            .center()
            .fill(if s.diff_mode == DiffMode::Split {
                c.row_active
            } else {
                rune::Color::TRANSPARENT
            })
            .hover_fill(if s.diff_mode == DiffMode::Split {
                c.row_active
            } else {
                c.row_hover
            })
            .on_press(|st: &mut AppState| st.toggle_diff_mode(DiffMode::Split))
            .child(icon(&icons::COLUMNS_2, 14.0).color(if s.diff_mode == DiffMode::Split {
                c.primary
            } else {
                c.text_muted
            })),
        row()
            .key("diff-mode-unified")
            .role("tab")
            .label("Unified diff")
            .help("Unified")
            .focusable(true)
            .h(24.0)
            .px(8.0)
            .radius(r::SEG)
            .center()
            .fill(if s.diff_mode == DiffMode::Unified {
                c.row_active
            } else {
                rune::Color::TRANSPARENT
            })
            .hover_fill(if s.diff_mode == DiffMode::Unified {
                c.row_active
            } else {
                c.row_hover
            })
            .on_press(|st: &mut AppState| st.toggle_diff_mode(DiffMode::Unified))
            .child(icon(&icons::ROWS_2, 14.0).color(if s.diff_mode == DiffMode::Unified {
                c.primary
            } else {
                c.text_muted
            })),
    ]);

    let mut controls = row()
        .gap(6.0)
        .center_y()
        .child(scope_groove)
        .child(mode_groove);
    if mobile {
        controls = controls.w_full().child(spacer());
    }
    controls = controls.child(components::icon_button(
        "diff-refresh",
        &icons::REFRESH,
        if s.diff_loading {
            "Loading diff…"
        } else {
            "Refresh diff"
        },
        28.0,
        |st: &mut AppState| st.refresh_diff(),
    ));

    let toolbar = if mobile {
        col()
            .key("diff-toolbar")
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(8.0)
            .gap(8.0)
            .fill(c.surface)
            .border_sides([0.0, 0.0, 1.0, 0.0], c.border_60)
            .child(row().w_full().min_w(0.0).gap(8.0).center_y().child(title_group))
            .child(controls)
    } else {
        row()
            .key("diff-toolbar")
            .w_full()
            .min_w(0.0)
            .h(sz::DIFF_HEADER_H)
            .px(16.0)
            .gap(8.0)
            .center_y()
            .fill(c.surface)
            .border_sides([0.0, 0.0, 1.0, 0.0], c.border_60)
            .child(title_group)
            .child(controls)
    };

    let body_content = if s.diff_file_diffs.is_empty() && s.conn == ConnState::Live {
        if s.diff_loading {
            components::empty_state("diff-empty", "Loading diff...", None, false)
        } else if let Some(err) = &s.diff_error {
            components::empty_state("diff-empty", err.clone(), None, true)
        } else {
            components::empty_state("diff-empty", "No diff changes in this scope", None, false)
        }
    } else {
        DiffView::new(
            |st: &AppState| &st.diff_state,
            |st: &mut AppState| &mut st.diff_state,
        )
        .scroll_bar(true)
        .build(s, k)
    };

    let body = col()
        .key("diff-body")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .fill(c.surface)
        .child(body_content);

    col()
        .key("diff-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(toolbar)
        .child(body)
}
