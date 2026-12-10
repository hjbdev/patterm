//! Streaming agent conversation view styled after Patterm's Vue transcript & floating composer.

use rune::{Cx, El, GrowthSpec, ScrollSpec, col, row, text};
use rune_kit::Kit;

use crate::components;
use crate::components::transcript::{self, SendDelivery, TranscriptHooks, TranscriptItem};
use crate::ds::{sz, ty};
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
    let host = session.and_then(|it| it.host.clone());
    let status_label = session.and_then(|it| it.status_label.clone());

    let active_proj_id = s.selected_project_id.as_deref();
    let active_wt_count = s
        .worktrees
        .iter()
        .filter(|w| active_proj_id.is_none_or(|pid| w.project_id == pid))
        .count();
    let proc_count = s
        .processes
        .iter()
        .filter(|p| active_proj_id.is_none_or(|pid| p.project_id == pid))
        .count();

    let h_pad = if mobile { 12.0 } else { 24.0 };

    // Vue `ContextHeader.vue:7-15`: borderless on `#151515`, title `15.5/500` (phone `16/500`)
    // + optional HostBadge + full StatusLabelPill (no status dot beside title).
    let mut title_row = row()
        .key("conv-title-row")
        .w_full()
        .gap(8.0)
        .center_y();
    if mobile {
        title_row = title_row.child(super::mobile_back_btn());
    }
    title_row = title_row
        .child(
            text(title)
                .font(if mobile {
                    ty::context_header_mobile()
                } else {
                    ty::context_header()
                })
                .color(c.primary)
                .shrink()
                .truncate(),
        )
        .children(host.as_ref().map(|h| components::host_badge(h)))
        .children(
            status_label
                .as_ref()
                .map(|label| components::status_label_pill(label, false)),
        );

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
    let state = conversation_cards::effective_status(s);
    if mobile && state != "idle" {
        chips = chips.child(conversation_cards::status_pill(state, None));
    }
    if active_wt_count > 0 {
        let label = if active_wt_count == 1 {
            "1 worktree".to_owned()
        } else {
            format!("{active_wt_count} worktrees")
        };
        chips = chips.child(theme::context_chip(
            &icons::FOLDER_GIT_2,
            label,
            false,
            |st: &mut AppState| {
                st.open_tab(Tab::Diff);
            },
        ));
    }
    if proc_count > 0 {
        let label = if proc_count == 1 {
            s.processes
                .iter()
                .find(|p| active_proj_id.is_none_or(|pid| p.project_id == pid))
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "1 server".to_owned())
        } else {
            format!("{proc_count} servers")
        };
        chips = chips.child(theme::context_chip(
            &icons::MONITOR_PLAY,
            label,
            false,
            |st: &mut AppState| {
                st.open_tab(Tab::Terminal);
            },
        ));
    }
    let todo_count = s.context.todos.len();
    if todo_count > 0 {
        let label = if todo_count == 1 {
            "1 todo".to_owned()
        } else {
            format!("{todo_count} todos")
        };
        chips = chips.child(theme::context_chip(
            &icons::LIST_TODO,
            label,
            s.context.sidebar_open,
            |st: &mut AppState| {
                st.context.sidebar_open = !st.context.sidebar_open;
                if st.context.sidebar_open {
                    st.ensure_session_context_loaded();
                    st.ensure_context_loaded();
                }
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
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .px(h_pad)
        .pt(if mobile { 6.0 } else { 16.0 })
        .pb(12.0)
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
            bot_bubbles: false,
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
                    .font(ty::body())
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
                .max_w(sz::CONVERSATION_MAX_W)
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
