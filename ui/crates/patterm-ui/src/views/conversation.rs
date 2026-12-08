//! Streaming agent conversation view styled after Patterm's Vue transcript & floating composer.

use rune::{Cx, El, GrowthSpec, ScrollSpec, TextStyle, col, icon, row, text};
use rune_kit::Kit;

use crate::components::transcript::{self, SendDelivery, TranscriptHooks, TranscriptItem};
use crate::state::{AppState, Tab};
use crate::theme::{self, icons};
use crate::views::composer;
use crate::views::conversation_cards;

pub fn view(
    s: &AppState,
    k: &Kit,
    cx: &mut Cx<AppState>,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = theme::c();
    let session = s.active_session();
    let title = session
        .map(|it| it.title.clone())
        .unwrap_or_else(|| "Conversation".into());
    let harness = session
        .map(|it| it.harness.clone())
        .unwrap_or_else(|| "agent".into());
    let activity = session
        .map(|it| it.activity.clone())
        .unwrap_or_else(|| "idle".into());

    let active_proj_id = s.selected_project_id.as_deref();
    let active_wt_branch = s
        .selected_worktree_id
        .as_deref()
        .and_then(|id| s.worktrees.iter().find(|w| w.id == id))
        .map(|w| w.branch.clone());
    let proc_count = s
        .processes
        .iter()
        .filter(|p| active_proj_id.is_none_or(|pid| p.project_id == pid))
        .count();

    let h_pad = if mobile { 12.0 } else { 24.0 };

    let mut title_row = row()
        .key("conv-title-row")
        .w_full()
        .gap(6.0)
        .center_y();
    if mobile {
        title_row = title_row.child(super::mobile_back_btn());
    }
    title_row = title_row
        .child(
            text(title)
                .font(TextStyle::new(if mobile { 16.0 } else { 15.5 }, 540.0).lh(21.0))
                .color(c.primary)
                .grow(1.0)
                .truncate(),
        )
        .child(icon(icons::harness_icon(&harness), 13.5).color(c.text_muted))
        .child(theme::status_dot(&activity));

    let mut chips = row()
        .key("conv-context-chips")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y();
    chips = if mobile {
        chips.scroll_x()
    } else {
        chips.flex_wrap()
    };
    // Phones keep the composer bar one row, so the agent's state leads here instead.
    let state = conversation_cards::effective_status(s);
    if mobile && state != "idle" {
        chips = chips.child(conversation_cards::status_pill(state, None));
    }
    if let Some(branch) = active_wt_branch {
        chips = chips.child(theme::context_chip(
            &icons::BRANCH,
            branch,
            false,
            |st: &mut AppState| {
                st.open_tab(Tab::Diff);
            },
        ));
    }
    if proc_count > 0 {
        let label = if proc_count == 1 {
            "1 terminal".to_owned()
        } else {
            format!("{proc_count} terminals")
        };
        chips = chips.child(theme::context_chip(
            &icons::TERMINAL,
            label,
            false,
            |st: &mut AppState| {
                st.open_tab(Tab::Terminal);
            },
        ));
    }
    chips = chips.child(theme::context_chip(
        &icons::CUBE,
        if s.inline_figure_open {
            "Hide figure"
        } else {
            "Figure"
        },
        s.inline_figure_open,
        |st: &mut AppState| {
            st.inline_figure_open = !st.inline_figure_open;
        },
    ));

    let header = col()
        .key("conv-header")
        .w_full()
        .max_w(800.0)
        .self_center()
        .px(h_pad)
        .pt(if mobile { 6.0 } else { 14.0 })
        .pb(10.0)
        .gap(8.0)
        .fill(c.surface)
        .child(title_row)
        .child(chips);

    let md_style = theme::patterm_markdown_style(k);
    let items: Vec<TranscriptItem<'_>> = s
        .messages
        .iter()
        .map(|row| {
            let send = if let Some(err) = s.conversation.send_failure(&row.id) {
                SendDelivery::Failed(err)
            } else if s.conversation.is_send_pending(&row.id) {
                SendDelivery::Pending
            } else {
                SendDelivery::Sent
            };
            TranscriptItem { row, send }
        })
        .collect();
    let grouped_rows = transcript::render_grouped(
        &items,
        &s.expanded_rows,
        &md_style,
        mobile,
        TranscriptHooks {
            key_prefix: "",
            show_working_dot: true,
            on_toggle_expand: AppState::toggle_row_expanded,
            on_retry_send: AppState::retry_send,
        },
    );

    let empty_notice = s.messages.is_empty().then(|| {
        let (msg, color) = if s.conversation_loading {
            ("Loading conversation...".to_owned(), c.text_muted)
        } else if let Some(err) = &s.conversation_error {
            (err.clone(), c.danger)
        } else {
            ("No messages yet".to_owned(), c.text_muted)
        };
        col()
            .key("conv-empty")
            .w_full()
            .py(36.0)
            .center()
            .child(
                text(msg)
                    .font(TextStyle::new(13.5, 440.0).lh(19.0))
                    .color(color)
                    .wrap(),
            )
    });

    let transcript = col()
        .key("conv-transcript-scroll")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::stick_bottom())
        .child(
            col()
                .key("conv-transcript-col")
                .w_full()
                .max_w(800.0)
                .self_center()
                .px(if mobile { 14.0 } else { 24.0 })
                .pt(8.0)
                .pb(20.0)
                .gap(16.0)
                .animated_changes()
                .growth(GrowthSpec::default())
                .children(empty_notice)
                .children(grouped_rows)
                .children(s.inline_figure_open.then(|| {
                    col()
                        .key("conv-inline-figure")
                        .w_full()
                        .min_w(0.0)
                        .pt(4.0)
                        .arrives_whole()
                        .child(s.figure.view(cx))
                })),
        );

    let composer_region = {
        let (window_w, window_h) = cx.window_size();
        let cards_max_h = if mobile {
            340.0
        } else {
            (window_h - 320.0).clamp(280.0, 900.0)
        };
        composer::region(s, k, mobile, cards_max_h, window_w < 1080.0, layer)
    };

    col()
        .key("conv-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(header)
        .child(transcript)
        .child(composer_region)
}
