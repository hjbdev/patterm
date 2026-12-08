//! Worktree diff viewer using `rune_kit::diff::DiffView` (Unified & Split modes).

use patterm_protocol::diffs::DiffScope;
use rune::{El, TextStyle, col, icon, row, spacer, text};
use rune_kit::diff::{DiffMode, DiffView};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use crate::state::{AppState, ConnState};
use crate::theme::{self, icons};

pub fn view(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let active_wt = s.selected_worktree_id.as_deref();
    let wt_branch = active_wt
        .and_then(|id| s.worktrees.iter().find(|w| w.id == id))
        .map(|w| w.branch.clone())
        .unwrap_or_else(|| "worktree".into());

    let mut title_group = row().grow(1.0).min_w(0.0).gap(8.0).center_y();
    if mobile {
        title_group = title_group.child(super::mobile_back_btn());
    }
    title_group = title_group
        .child(icon(&icons::BRANCH, 14.0).color(c.text_muted))
        .child(
            text(wt_branch)
                .font(k.ty.mono)
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            Badge::new(&s.diff_summary_label)
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        );

    let mut controls = row()
        .gap(4.0)
        .center_y()
        .child(seg_btn("Branch", s.diff_scope == DiffScope::Branch, |st| {
            st.toggle_diff_scope(DiffScope::Branch);
        }))
        .child(seg_btn(
            if mobile { "Local" } else { "Uncommitted" },
            s.diff_scope == DiffScope::Uncommitted,
            |st| {
                st.toggle_diff_scope(DiffScope::Uncommitted);
            },
        ))
        .child(seg_btn("Split", s.diff_mode == DiffMode::Split, |st| {
            st.toggle_diff_mode(DiffMode::Split);
        }))
        .child(seg_btn("Unified", s.diff_mode == DiffMode::Unified, |st| {
            st.toggle_diff_mode(DiffMode::Unified);
        }));
    if mobile {
        controls = controls.w_full().child(spacer());
    }
    controls = controls.child(
        Button::new(if s.diff_loading { "Loading..." } else { "Refresh" })
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Regular)
            .on_press(|st: &mut AppState| st.refresh_diff())
            .build(k),
    );

    let toolbar = if mobile {
        col()
            .key("diff-toolbar")
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(8.0)
            .gap(8.0)
            .fill(c.surface)
            .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
            .child(row().w_full().min_w(0.0).gap(8.0).center_y().child(title_group))
            .child(controls)
    } else {
        row()
            .key("diff-toolbar")
            .w_full()
            .min_w(0.0)
            .px(16.0)
            .py(8.0)
            .gap(8.0)
            .center_y()
            .fill(c.surface)
            .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
            .child(title_group)
            .child(controls)
    };

    let body_content = if s.diff_file_diffs.is_empty() && s.conn == ConnState::Live {
        col()
            .key("diff-empty")
            .grow(1.0)
            .w_full()
            .center()
            .padding(24.0)
            .child(
                text(if s.diff_loading {
                    "Loading diff..."
                } else {
                    "No diff changes in this scope"
                })
                .font(TextStyle::new(13.5, 440.0).lh(19.0))
                .color(c.text_muted),
            )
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

fn seg_btn(label: &str, active: bool, on_press: fn(&mut AppState)) -> El {
    let c = theme::c();
    let label = label.to_owned();
    row()
        .role("button")
        .label(label.clone())
        .h(28.0)
        .px(10.0)
        .radius(7.0)
        .continuous_corners()
        .center()
        .fill(if active { c.chip_active } else { c.chip_bg })
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .on_press(on_press)
        .child(
            text(label)
                .font(TextStyle::new(12.5, if active { 540.0 } else { 440.0 }).lh(16.0))
                .color(if active { c.primary } else { c.text_soft })
                .single_line(),
        )
}
