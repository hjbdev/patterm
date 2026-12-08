//! Streaming agent conversation view styled after Patterm's Vue transcript & floating composer.

use patterm_protocol::conversation::{MessageKind, Role};
use rune::{Cx, El, GrowthSpec, PillStyle, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Kit, Markdown, TextArea};

use crate::motion;
use crate::state::{AppState, ChatRow, Tab};
use crate::theme::{self, icons};

pub fn view(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, mobile: bool) -> El {
    let c = theme::c();
    let session = s.active_session();
    let title = session
        .map(|it| it.title.clone())
        .unwrap_or_else(|| "Conversation".into());
    let harness = session
        .map(|it| it.harness.clone())
        .unwrap_or_else(|| "agent".into());
    let model = session.and_then(|it| it.model.clone());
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
    let grouped_rows = render_grouped_messages(s, &md_style, mobile);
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

    let mention_chip_btn = |id: &'static str, label: &'static str| -> El {
        row()
            .role("button")
            .label(format!("Insert {label}"))
            .h(26.0)
            .px(8.0)
            .radius(6.0)
            .center_y()
            .fill(c.chip_bg)
            .hover_fill(c.chip_hover)
            .press_fill(c.chip_active)
            .on_press(move |st: &mut AppState| st.insert_mention_pill(id, label))
            .child(
                text(label)
                    .font(TextStyle::new(12.0, 440.0).lh(14.0))
                    .color(c.text_muted)
                    .single_line(),
            )
    };

    let wt_chip_btn = row()
        .role("button")
        .label("Insert worktree mention")
        .h(26.0)
        .px(8.0)
        .radius(6.0)
        .center_y()
        .fill(c.chip_bg)
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .on_press(|st: &mut AppState| {
            let branch = st
                .selected_worktree_id
                .as_deref()
                .and_then(|id| st.worktrees.iter().find(|w| w.id == id))
                .map(|w| w.branch.clone())
                .unwrap_or_else(|| "rune-ui-spike".into());
            st.insert_mention_pill("wt:active", &format!("@{branch}"));
        })
        .child(
            text(if mobile { "@wt" } else { "@worktree" })
                .font(TextStyle::new(12.0, 440.0).lh(14.0))
                .color(c.text_muted)
                .single_line(),
        );

    let mut toolbar_row = row()
        .key("conv-composer-bar")
        .w_full()
        .px(10.0)
        .pb(8.0)
        .pt(2.0)
        .gap(6.0)
        .center_y()
        .child(
            col()
                .w(24.0)
                .h(24.0)
                .center()
                .child(icon(icons::harness_icon(&harness), 14.0).color(c.text_muted)),
        );

    if !mobile {
        if let Some(model) = model {
            toolbar_row = toolbar_row.child(
                text(model)
                    .font(TextStyle::new(12.5, 440.0).lh(16.0))
                    .color(c.text_muted)
                    .single_line(),
            );
        }
    }

    let mention_bg = c.mention_bg;
    let mention_fg = c.mention_fg;
    let mention_border = c.mention_border;

    toolbar_row = toolbar_row
        .child(mention_chip_btn("pkg:patterm-ui", "@patterm-ui"))
        .child(wt_chip_btn)
        .child(spacer())
        .child(
            row()
                .key("conv-send-btn")
                .role("button")
                .label("Send message")
                .w(32.0)
                .h(32.0)
                .radius(16.0)
                .center()
                .fill(c.primary)
                .hover_brightness(0.92)
                .press_scale(0.94)
                .on_press(|st: &mut AppState| st.send_chat_message())
                .child(icon(&icons::ARROW_UP, 16.0).color(c.primary_fg)),
        );

    let composer_card = col()
        .key("conv-composer-card")
        .w_full()
        .fill(c.composer_bg)
        .border(1.0, c.border_subtle)
        .radius(16.0)
        .continuous_corners()
        .shadow(2.0, 12.0, rune::Color::BLACK.alpha(0.35))
        .child(
            col()
                .w_full()
                .px(8.0)
                .pt(6.0)
                .pb(2.0)
                .child(
                    TextArea::new(&s.composer)
                        .plain()
                        .placeholder("Message agent...")
                        .label("Message composer")
                        .width(None)
                        .auto_grow(1, 6)
                        .pill_style(move |_| {
                            PillStyle::new()
                                .bg(mention_bg)
                                .fg(mention_fg)
                                .ring(mention_border, 1.0)
                                .radius(5.0)
                                .pad_x(6.0)
                                .margin_x(2.0)
                        })
                        .on_edit(|st: &mut AppState| &mut st.composer)
                        .on_submit(|st: &mut AppState, _| st.send_chat_message())
                        .build(k),
                ),
        )
        .child(toolbar_row);

    let composer_wrap = col()
        .key("conv-composer-wrap")
        .w_full()
        .max_w(800.0)
        .self_center()
        .px(if mobile { 10.0 } else { 24.0 })
        .pb(if mobile { 10.0 } else { 14.0 })
        .pt(4.0)
        .child(composer_card);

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
        .child(composer_wrap)
}

fn render_grouped_messages(
    s: &AppState,
    md_style: &rune_kit::MarkdownStyle,
    mobile: bool,
) -> Vec<El> {
    let mut out = Vec::new();
    let msgs = &s.messages;
    let mut i = 0;

    while i < msgs.len() {
        let kind = msgs[i].kind;
        if kind == MessageKind::Tool || kind == MessageKind::Reasoning {
            let start = i;
            while i < msgs.len()
                && (msgs[i].kind == MessageKind::Tool || msgs[i].kind == MessageKind::Reasoning)
            {
                i += 1;
            }
            let slice = &msgs[start..i];
            if slice.len() == 1 {
                out.push(render_single_quiet_row(s, &slice[0], false));
            } else {
                out.push(render_tool_group(s, slice));
            }
            continue;
        }

        out.push(render_text_or_notice(&msgs[i], md_style, mobile));
        i += 1;
    }

    out
}

fn render_tool_group(s: &AppState, rows: &[ChatRow]) -> El {
    let c = theme::c();
    let group_key = format!("grp-{}", rows[0].id);
    let open = s.expanded_rows.contains(&group_key);

    let tool_count = rows.iter().filter(|r| r.kind == MessageKind::Tool).count();
    let label = if tool_count > 0 {
        let names: Vec<String> = rows
            .iter()
            .filter(|r| r.kind == MessageKind::Tool)
            .filter_map(|r| r.title.clone().or_else(|| r.tool_name.clone()))
            .take(3)
            .collect();
        let tail = if names.is_empty() {
            format!("{tool_count} tools")
        } else if tool_count > names.len() {
            format!("{} (+{})", names.join(", "), tool_count - names.len())
        } else {
            names.join(", ")
        };
        ("Used ".to_owned(), tail)
    } else {
        ("Thought".to_owned(), String::new())
    };

    let hdr_key = format!("hdr-{group_key}");
    let toggle_key = group_key.clone();
    let keep_hdr = hdr_key.clone();
    let header = row()
        .key(hdr_key)
        .role("button")
        .label(format!("{} {}", label.0, label.1))
        .w_full()
        .px(2.0)
        .py(5.0)
        .gap(5.0)
        .radius(6.0)
        .center_y()
        .opacity(if open { 1.0 } else { 0.62 })
        .hover_fill(c.row_hover)
        .on_press_tx(move |st: &mut AppState, tx| {
            st.toggle_row_expanded(&toggle_key);
            tx.keep_on_screen(&keep_hdr);
        })
        .child(
            text(label.0)
                .font(TextStyle::new(13.0, 440.0).lh(18.0))
                .color(c.text_muted)
                .single_line(),
        )
        .children((!label.1.is_empty()).then(|| {
            text(label.1)
                .font(TextStyle::new(13.0, 500.0).lh(18.0))
                .color(c.primary)
                .shrink()
                .truncate()
        }))
        .child(icon(
            if open {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            13.0,
        )
        .color(c.text_muted));

    let steps_key = format!("steps-{group_key}");
    let mut container = motion::apply_accordion(
        col().key(group_key).w_full().min_w(0.0).gap(4.0).child(header),
    );
    if open {
        container = container.child(
            col()
                .key(steps_key)
                .w_full()
                .min_w(0.0)
                .pl(14.0)
                .gap(4.0)
                .animated_changes()
                .growth(GrowthSpec::default())
                .children(rows.iter().map(|r| render_single_quiet_row(s, r, true))),
        );
    }
    container
}

fn render_single_quiet_row(s: &AppState, m: &ChatRow, nested: bool) -> El {
    let c = theme::c();
    let open = s.expanded_rows.contains(&m.id);
    let key = m.id.clone();

    if m.kind == MessageKind::Reasoning {
        let hdr_key = format!("reason-hdr-{key}");
        let toggle_key = key.clone();
        let keep_hdr = hdr_key.clone();
        let header = row()
            .key(hdr_key)
            .role("button")
            .label("Reasoning")
            .w_full()
            .px(if nested { 8.0 } else { 2.0 })
            .py(4.0)
            .gap(6.0)
            .radius(6.0)
            .center_y()
            .opacity(if open || nested { 0.9 } else { 0.62 })
            .hover_fill(c.row_hover)
            .on_press_tx(move |st: &mut AppState, tx| {
                st.toggle_row_expanded(&toggle_key);
                tx.keep_on_screen(&keep_hdr);
            })
            .child(
                text("Thought")
                    .font(TextStyle::new(13.0, 460.0).lh(18.0))
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(icon(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                13.0,
            )
            .color(c.text_muted));

        let mut block = motion::apply_accordion(
            col()
                .key(format!("row-{}", m.id))
                .w_full()
                .min_w(0.0)
                .child(header),
        );
        if open {
            block = block.child(
                text(m.text.clone())
                    .px(8.0)
                    .py(4.0)
                    .font(TextStyle::new(13.0, 400.0).lh(19.0))
                    .color(c.text_muted)
                    .wrap()
                    .selectable(true),
            );
        }
        return block;
    }

    let title = m
        .title
        .clone()
        .or_else(|| m.tool_name.clone())
        .unwrap_or_else(|| "Tool".into());
    let target = m.tool_target.clone().unwrap_or_default();
    let has_detail = m.tool_command.is_some() || !m.text.trim().is_empty();
    let hdr_key = format!("tool-hdr-{key}");
    let toggle_key = key.clone();
    let keep_hdr = hdr_key.clone();

    let mut header = row()
        .key(hdr_key)
        .role("button")
        .label(format!("{title} {target}"))
        .w_full()
        .min_w(0.0)
        .px(if nested { 8.0 } else { 2.0 })
        .py(4.5)
        .gap(8.0)
        .radius(6.0)
        .center_y()
        .opacity(if open { 1.0 } else if nested { 0.85 } else { 0.62 })
        .hover_fill(c.row_hover)
        .on_press_tx(move |st: &mut AppState, tx| {
            st.toggle_row_expanded(&toggle_key);
            tx.keep_on_screen(&keep_hdr);
        })
        .child(
            text(title)
                .font(TextStyle::new(13.0, 460.0).lh(18.0))
                .color(if m.tool_failed { c.danger } else { c.primary })
                .single_line(),
        );

    if !target.is_empty() {
        header = header.child(
            text(target)
                .font(TextStyle::new(13.0, 400.0).lh(18.0))
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    } else {
        header = header.child(spacer());
    }

    if has_detail {
        header = header.child(
            icon(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                13.0,
            )
            .color(c.text_faint),
        );
    }

    let mut container = motion::apply_accordion(
        col()
            .key(format!("row-{}", m.id))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(header),
    );

    if open && has_detail {
        let mut block = col()
            .key(format!("tool-block-{}", m.id))
            .w_full()
            .min_w(0.0)
            .radius(10.0)
            .continuous_corners()
            .fill(c.tool_block_bg)
            .border(1.0, c.border_subtle);

        if let Some(cmd) = &m.tool_command {
            let has_out = !m.text.trim().is_empty();
            let mut cmd_row = row()
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .items_start()
                .fill(rune::Color::WHITE.alpha(0.025))
                .child(
                    text("$")
                        .font(TextStyle::new(12.5, 500.0).mono().lh(19.0))
                        .color(c.success)
                        .single_line(),
                )
                .child(
                    text(cmd.clone())
                        .font(TextStyle::new(12.5, 400.0).mono().lh(19.0))
                        .color(c.text_soft)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .selectable(true),
                );
            if has_out {
                cmd_row = cmd_row.border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell);
            }
            block = block.child(cmd_row);
        }

        if !m.text.trim().is_empty() {
            let preview = cap_lines(&m.text, 16);
            block = block.child(
                text(preview)
                    .w_full()
                    .px(12.0)
                    .py(8.0)
                    .font(TextStyle::new(12.5, 400.0).mono().lh(19.0))
                    .color(if m.tool_failed { c.danger } else { c.text_muted })
                    .wrap()
                    .selectable(true),
            );
        }

        container = container.child(block);
    }

    container
}

fn render_text_or_notice(
    m: &ChatRow,
    md_style: &rune_kit::MarkdownStyle,
    mobile: bool,
) -> El {
    let c = theme::c();
    match m.kind {
        MessageKind::Notice => row()
            .key(format!("row-{}", m.id))
            .w_full()
            .min_w(0.0)
            .py(2.0)
            .gap(6.0)
            .items_start()
            .arrives_whole()
            .child(
                col().pt(2.0).child(
                    icon(&icons::WARNING, 13.0).color(if m.tool_failed {
                        c.danger
                    } else {
                        c.warning
                    }),
                ),
            )
            .child(
                text(m.text.clone())
                    .font(TextStyle::new(12.5, 400.0).lh(18.0))
                    .color(if m.tool_failed {
                        c.danger
                    } else {
                        c.text_muted
                    })
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap()
                    .selectable(true),
            ),
        _ if m.role == Role::User => row()
            .key(format!("row-{}", m.id))
            .w_full()
            .min_w(0.0)
            .justify_end()
            .arrives_whole()
            .child(
                col()
                    .min_w(0.0)
                    .max_w(if mobile { 300.0 } else { 540.0 })
                    .px(14.0)
                    .py(9.5)
                    .radius(14.0)
                    .continuous_corners()
                    .fill(c.muted)
                    .child(
                        text(m.text.clone())
                            .font(TextStyle::new(14.0, 400.0).lh(21.0))
                            .color(c.primary)
                            .wrap_anywhere()
                            .selectable(true),
                    ),
            ),
        _ => {
            let mut body = col()
                .key(format!("row-{}", m.id))
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .streaming(m.streaming)
                .child(
                    Markdown::new(&m.text)
                        .streaming(m.streaming)
                        .selectable(true)
                        .scroll_wide(true)
                        .wrap_anywhere(true)
                        .render(md_style),
                );
            if m.streaming {
                body = body.child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(el().w(6.0).h(6.0).radius(3.0).fill(c.success))
                        .child(
                            text("Working...")
                                .font(TextStyle::new(12.0, 440.0).lh(16.0))
                                .color(c.text_muted)
                                .single_line(),
                        ),
                );
            }
            body
        }
    }
}

fn cap_lines(s: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    if lines.len() <= max_lines {
        s.to_owned()
    } else {
        let hidden = lines.len() - max_lines;
        let tail = lines[lines.len() - max_lines..].join("\n");
        format!("... ({hidden} earlier lines)\n{tail}")
    }
}
