//! Shared grouped chat transcript renderer used by both Agent Conversations and Bots.
//!
//! Renders contiguous Tool/Reasoning rows as collapsible `fold_glide` groups with
//! `tx.keep_on_screen`, user bubbles with optimistic Pending/Failed + Retry states,
//! warning/error notices, and streaming `rune_kit::Markdown` assistant turns.

use std::collections::HashSet;

use patterm_protocol::conversation::{MessageKind, Role};
use rune::{Color, El, GrowthSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Markdown, MarkdownStyle};

use crate::motion;
use crate::state::{AppState, ChatRow};
use crate::theme::{self, icons};

/// Delivery status of a single transcript row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendDelivery<'a> {
    Sent,
    Pending,
    Failed(&'a str),
}

/// Borrowed view of one row fed into [`render_grouped`].
pub struct TranscriptItem<'a> {
    pub row: &'a ChatRow,
    pub send: SendDelivery<'a>,
}

/// Caller callbacks & key prefix separating Agent and Bot transcripts.
#[derive(Clone, Copy)]
pub struct TranscriptHooks {
    pub key_prefix: &'static str,
    pub show_working_dot: bool,
    pub on_toggle_expand: fn(&mut AppState, &str),
    pub on_retry_send: fn(&mut AppState, &str),
}

/// Render a list of transcript items, grouping consecutive Tool/Reasoning rows into
/// collapsible accordions while keeping text, notices, and optimistic sends top-level.
pub fn render_grouped(
    items: &[TranscriptItem<'_>],
    expanded: &HashSet<String>,
    md_style: &MarkdownStyle,
    mobile: bool,
    hooks: TranscriptHooks,
) -> Vec<El> {
    let mut out = Vec::new();
    let mut i = 0;

    while i < items.len() {
        let kind = items[i].row.kind;
        let sent = items[i].send == SendDelivery::Sent;
        if sent && (kind == MessageKind::Tool || kind == MessageKind::Reasoning) {
            let start = i;
            while i < items.len()
                && items[i].send == SendDelivery::Sent
                && (items[i].row.kind == MessageKind::Tool
                    || items[i].row.kind == MessageKind::Reasoning)
            {
                i += 1;
            }
            let slice = &items[start..i];
            if slice.len() == 1 {
                out.push(render_quiet_row(slice[0].row, expanded, false, hooks));
            } else {
                out.push(render_tool_group(slice, expanded, hooks));
            }
            continue;
        }

        out.push(render_text_or_notice(&items[i], md_style, mobile, hooks));
        i += 1;
    }

    out
}

fn render_tool_group(
    rows: &[TranscriptItem<'_>],
    expanded: &HashSet<String>,
    hooks: TranscriptHooks,
) -> El {
    let c = theme::c();
    let p = hooks.key_prefix;
    let group_key = format!("{p}grp-{}", rows[0].row.id);
    let open = expanded.contains(&group_key);

    let tool_count = rows
        .iter()
        .filter(|item| item.row.kind == MessageKind::Tool)
        .count();
    let label = if tool_count > 0 {
        let names: Vec<String> = rows
            .iter()
            .filter(|item| item.row.kind == MessageKind::Tool)
            .filter_map(|item| item.row.title.clone().or_else(|| item.row.tool_name.clone()))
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

    let hdr_key = format!("{p}hdr-{group_key}");
    let toggle_key = group_key.clone();
    let keep_hdr = hdr_key.clone();
    let on_toggle = hooks.on_toggle_expand;
    let header = row()
        .key(hdr_key)
        .role("button")
        .label(format!("{} {}", label.0, label.1))
        .focusable(true)
        .w_full()
        .px(2.0)
        .py(5.0)
        .gap(5.0)
        .radius(6.0)
        .center_y()
        .opacity(if open { 1.0 } else { 0.62 })
        .hover_fill(c.row_hover)
        .on_press_tx(move |st: &mut AppState, tx| {
            on_toggle(st, &toggle_key);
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
        .child(
            icon(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                13.0,
            )
            .color(c.text_muted),
        );

    let steps_key = format!("{p}steps-{group_key}");
    let mut container = motion::apply_accordion(
        col()
            .key(group_key)
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(header),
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
                .children(
                    rows.iter()
                        .map(|item| render_quiet_row(item.row, expanded, true, hooks)),
                ),
        );
    }
    container
}

fn render_quiet_row(
    m: &ChatRow,
    expanded: &HashSet<String>,
    nested: bool,
    hooks: TranscriptHooks,
) -> El {
    let c = theme::c();
    let p = hooks.key_prefix;
    let open = expanded.contains(&m.id);
    let key = m.id.clone();
    let on_toggle = hooks.on_toggle_expand;

    if m.kind == MessageKind::Reasoning {
        let hdr_key = format!("{p}reason-hdr-{key}");
        let toggle_key = key.clone();
        let keep_hdr = hdr_key.clone();
        let header = row()
            .key(hdr_key)
            .role("button")
            .label("Reasoning")
            .focusable(true)
            .w_full()
            .px(if nested { 8.0 } else { 2.0 })
            .py(4.0)
            .gap(6.0)
            .radius(6.0)
            .center_y()
            .opacity(if open || nested { 0.9 } else { 0.62 })
            .hover_fill(c.row_hover)
            .on_press_tx(move |st: &mut AppState, tx| {
                on_toggle(st, &toggle_key);
                tx.keep_on_screen(&keep_hdr);
            })
            .child(
                text("Thought")
                    .font(TextStyle::new(13.0, 460.0).lh(18.0))
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(
                icon(
                    if open {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    13.0,
                )
                .color(c.text_muted),
            );

        let mut block = motion::apply_accordion(
            col()
                .key(format!("{p}row-{}", m.id))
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
    let hdr_key = format!("{p}tool-hdr-{key}");
    let toggle_key = key.clone();
    let keep_hdr = hdr_key.clone();

    let mut header = row()
        .key(hdr_key)
        .role("button")
        .label(format!("{title} {target}"))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .px(if nested { 8.0 } else { 2.0 })
        .py(4.5)
        .gap(8.0)
        .radius(6.0)
        .center_y()
        .opacity(if open {
            1.0
        } else if nested {
            0.85
        } else {
            0.62
        })
        .hover_fill(c.row_hover)
        .on_press_tx(move |st: &mut AppState, tx| {
            on_toggle(st, &toggle_key);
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
            .key(format!("{p}row-{}", m.id))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(header),
    );

    if open && has_detail {
        let mut block = col()
            .key(format!("{p}tool-block-{}", m.id))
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
                .fill(Color::WHITE.alpha(0.025))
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
                )
                .child(copy_button(
                    format!("{p}copy-cmd-{}", m.id),
                    cmd.clone(),
                    "Copy command",
                ));
            if has_out {
                cmd_row = cmd_row.border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell);
            }
            block = block.child(cmd_row);
        }

        if !m.text.trim().is_empty() {
            let preview = cap_lines(&m.text, 16);
            block = block
                .child(
                    row()
                        .key(format!("{p}tool-output-hdr-{}", m.id))
                        .w_full()
                        .px(12.0)
                        .pt(6.0)
                        .gap(6.0)
                        .center_y()
                        .child(
                            text("Output")
                                .font(TextStyle::new(11.0, 500.0).lh(14.0))
                                .color(c.text_faint)
                                .single_line(),
                        )
                        .child(spacer())
                        .child(copy_button(
                            format!("{p}copy-out-{}", m.id),
                            m.text.clone(),
                            "Copy output",
                        )),
                )
                .child(
                    text(preview)
                        .w_full()
                        .px(12.0)
                        .pb(8.0)
                        .pt(2.0)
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
    item: &TranscriptItem<'_>,
    md_style: &MarkdownStyle,
    mobile: bool,
    hooks: TranscriptHooks,
) -> El {
    let c = theme::c();
    let p = hooks.key_prefix;
    let m = item.row;

    match m.kind {
        MessageKind::Notice => row()
            .key(format!("{p}row-{}", m.id))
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
        _ if m.role == Role::User => {
            let pending = item.send == SendDelivery::Pending;
            let failure = match item.send {
                SendDelivery::Failed(err) => Some(err.to_owned()),
                _ => None,
            };

            let mut bubble = col()
                .min_w(0.0)
                .max_w(if mobile { 300.0 } else { 540.0 })
                .px(14.0)
                .py(9.5)
                .radius(14.0)
                .continuous_corners()
                .fill(c.muted)
                .opacity(if pending { 0.7 } else { 1.0 })
                .child(
                    text(m.text.clone())
                        .font(TextStyle::new(14.0, 400.0).lh(21.0))
                        .color(c.primary)
                        .wrap_anywhere()
                        .selectable(true),
                );

            if let Some(error) = failure {
                let on_retry = hooks.on_retry_send;
                bubble = bubble
                    .border(1.0, c.danger.alpha(0.45))
                    .child(
                        row()
                            .key(format!("{p}send-failed-{}", m.id))
                            .w_full()
                            .min_w(0.0)
                            .gap(8.0)
                            .pt(6.0)
                            .center_y()
                            .child(
                                text("Not sent")
                                    .font(TextStyle::new(11.5, 520.0).lh(15.0))
                                    .color(c.danger)
                                    .single_line(),
                            )
                            .child(
                                text(error)
                                    .font(TextStyle::new(11.5, 400.0).lh(15.0))
                                    .color(c.text_muted)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate(),
                            )
                            .child(retry_button(p, m.id.clone(), on_retry)),
                    );
            } else if pending {
                bubble = bubble.child(
                    row()
                        .key(format!("{p}send-pending-{}", m.id))
                        .gap(6.0)
                        .pt(4.0)
                        .center_y()
                        .child(el().w(5.0).h(5.0).radius(2.5).fill(c.text_muted))
                        .child(
                            text("Sending…")
                                .font(TextStyle::new(11.5, 440.0).lh(15.0))
                                .color(c.text_faint)
                                .single_line(),
                        ),
                );
            }

            row()
                .key(format!("{p}row-{}", m.id))
                .w_full()
                .min_w(0.0)
                .justify_end()
                .arrives_whole()
                .child(bubble)
        }
        _ => {
            let mut body = col()
                .key(format!("{p}row-{}", m.id))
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
            if hooks.show_working_dot && m.streaming {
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

fn retry_button(
    prefix: &'static str,
    message_id: String,
    on_retry: fn(&mut AppState, &str),
) -> El {
    let c = theme::c();
    row()
        .key(format!("{prefix}send-retry-{message_id}"))
        .role("button")
        .label("Retry sending")
        .focusable(true)
        .h(22.0)
        .px(8.0)
        .radius(6.0)
        .continuous_corners()
        .center()
        .fill(c.chip_bg)
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .press_scale(0.96)
        .on_press(move |st: &mut AppState| on_retry(st, &message_id))
        .child(
            text("Retry")
                .font(TextStyle::new(11.5, 520.0).lh(14.0))
                .color(c.primary)
                .single_line(),
        )
}

fn copy_button(key: String, content: String, label: &str) -> El {
    let c = theme::c();
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .focusable(true)
        .w(20.0)
        .h(20.0)
        .radius(5.0)
        .center()
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .press_scale(0.94)
        .on_press_tx(move |_st: &mut AppState, tx: &mut rune::Tx| {
            tx.copy(content.clone());
        })
        .child(icon(&rune_theme_opencode::icons::COPY, 11.0).color(c.text_faint))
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
