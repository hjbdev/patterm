//! Worktree diff viewer using `rune_kit::diff::DiffView` (Unified & Split modes).

use patterm_protocol::diffs::DiffScope;
use rune::{El, col, row, text};
use rune_kit::diff::{DiffMode, DiffView};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use crate::state::AppState;

pub fn view(s: &AppState, k: &Kit) -> El {
    let active_wt = s.selected_worktree_id.as_deref();
    let wt_branch = active_wt
        .and_then(|id| s.worktrees.iter().find(|w| w.id == id))
        .map(|w| w.branch.clone())
        .unwrap_or_else(|| "worktree".into());

    let toolbar = row()
        .key("diff-toolbar")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.layer_01)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(wt_branch)
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(Badge::new(&s.diff_summary_label).variant(BadgeVariant::Subtle).mono().build(k)),
        )
        .child(
            Button::new("Branch")
                .variant(if s.diff_scope == DiffScope::Branch {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.toggle_diff_scope(DiffScope::Branch))
                .build(k),
        )
        .child(
            Button::new("Uncommitted")
                .variant(if s.diff_scope == DiffScope::Uncommitted {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.toggle_diff_scope(DiffScope::Uncommitted))
                .build(k),
        )
        .child(
            Button::new("Split")
                .variant(if s.diff_mode == DiffMode::Split {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.toggle_diff_mode(DiffMode::Split))
                .build(k),
        )
        .child(
            Button::new("Unified")
                .variant(if s.diff_mode == DiffMode::Unified {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.toggle_diff_mode(DiffMode::Unified))
                .build(k),
        )
        .child(
            Button::new(if s.diff_loading { "Loading..." } else { "Refresh" })
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.refresh_diff())
                .build(k),
        );

    let body = col()
        .key("diff-body")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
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
        .child(toolbar)
        .child(body)
}
