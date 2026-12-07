//! Worktree diff viewer using `rune_kit::diff::DiffView` (Unified & Split modes).

use patterm_protocol::diffs::DiffScope;
use rune::{El, TextStyle, col, icon, row, text};
use rune_kit::diff::{DiffMode, DiffView};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use crate::state::AppState;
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
                .truncate(),
        )
        .child(
            Badge::new(&s.diff_summary_label)
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        );

    let toolbar = row()
        .key("diff-toolbar")
        .w_full()
        .min_w(0.0)
        .px(if mobile { 8.0 } else { 16.0 })
        .py(8.0)
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(title_group)
        .child(
            row()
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
                }))
                .child(
                    Button::new(if s.diff_loading { "Loading..." } else { "Refresh" })
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.refresh_diff())
                        .build(k),
                ),
        );

    let body = col()
        .key("diff-body")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .fill(c.surface)
        .child(
            DiffView::new(
                |st: &AppState| &st.diff_state,
                |st: &mut AppState| &mut st.diff_state,
            )
            .scroll_bar(true)
            .build(s, k),
        );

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
