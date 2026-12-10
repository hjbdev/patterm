//! Shared grouped chat transcript renderer used by both Agent Conversations and Bots.
//!
//! Renders contiguous Tool/Reasoning rows as collapsible `fold_glide` groups with
//! `tx.keep_on_screen`, user bubbles with optimistic Pending/Failed + Retry states,
//! warning/error notices, and streaming `rune_kit::Markdown` assistant turns.

use std::collections::HashSet;

use patterm_protocol::conversation::{MessageKind, Role};
use rune::{Color, El, GrowthSpec, col, icon, row, spacer, text};
use rune_kit::{Markdown, MarkdownStyle};

use crate::ds::{self, r, ty};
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
    pub bot_bubbles: bool,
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
        .px(4.0)
        .py(5.0)
        .gap(5.0)
        .radius(r::SM)
        .center_y()
        .opacity(if open { 1.0 } else { 0.55 })
        .hover_fill(c.row_hover)
        .on_press_tx(move |st: &mut AppState, tx| {
            on_toggle(st, &toggle_key);
            tx.keep_on_screen(&keep_hdr);
        })
        .child(
            text(label.0)
                .font(ty::tool_row())
                .color(c.text_muted)
                .single_line(),
        )
        .children((!label.1.is_empty()).then(|| {
            text(label.1)
                .font(ty::tool_row_medium())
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
                14.0,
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
            .px(if nested { 8.0 } else { 4.0 })
            .py(4.0)
            .gap(6.0)
            .radius(r::SM)
            .center_y()
            .opacity(if open || nested { 0.9 } else { 0.55 })
            .fill(if open {
                c.tool_section
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(c.row_hover)
            .on_press_tx(move |st: &mut AppState, tx| {
                on_toggle(st, &toggle_key);
                tx.keep_on_screen(&keep_hdr);
            })
            .child(
                text("Thought")
                    .font(ty::tool_row_medium())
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
                    14.0,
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
                    .font(ty::tool_row())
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

    // Vue `.tool-row`: sits outside `.tool-block`, no leading caret, `rounded 0.5rem`,
    // hover white/3%, expanded white/5%.
    let mut header = row()
        .key(hdr_key)
        .role("button")
        .label(format!("{title} {target}"))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .px(if nested { 8.0 } else { 4.0 })
        .py(4.5)
        .gap(8.0)
        .radius(r::SM)
        .center_y()
        .opacity(if open {
            1.0
        } else if nested {
            0.85
        } else {
            0.55
        })
        .fill(if open {
            c.tool_section
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(c.row_hover)
        .on_press_tx(move |st: &mut AppState, tx| {
            on_toggle(st, &toggle_key);
            tx.keep_on_screen(&keep_hdr);
        })
        .child(
            text(title)
                .font(ty::tool_row_medium())
                .color(if m.tool_failed { c.danger } else { c.primary })
                .single_line(),
        );

    if !target.is_empty() {
        header = header.child(
            text(target)
                .font(ty::tool_row())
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
                14.0,
            )
            .color(c.text_muted),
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
            .border(1.0, c.tool_border);

        if let Some(cmd) = &m.tool_command {
            let has_out = !m.text.trim().is_empty();
            let mut cmd_row = row()
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .items_start()
                .fill(c.tool_cmd_bg)
                .child(
                    text("$")
                        .font(ty::mono_sm())
                        .color(c.success)
                        .single_line(),
                )
                .child(
                    text(cmd.clone())
                        .font(ty::mono_sm())
                        .color(c.tool_code)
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
                cmd_row = cmd_row.border_sides([0.0, 0.0, 1.0, 0.0], c.tool_section);
            }
            block = block.child(cmd_row);
        }

        if !m.text.trim().is_empty() {
            let preview = cap_lines(&m.text, 16);
            block = block.child(
                row()
                    .key(format!("{p}tool-output-{}", m.id))
                    .w_full()
                    .min_w(0.0)
                    .px(12.0)
                    .py(8.0)
                    .gap(8.0)
                    .items_start()
                    .child(
                        text(preview)
                            .grow(1.0)
                            .min_w(0.0)
                            .font(ty::mono_sm())
                            .color(if m.tool_failed {
                                c.danger
                            } else {
                                c.tool_target
                            })
                            .wrap()
                            .selectable(true),
                    )
                    .child(copy_button(
                        format!("{p}copy-out-{}", m.id),
                        m.text.clone(),
                        "Copy output",
                    )),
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
                    icon(&icons::WARNING, 14.0).color(if m.tool_failed {
                        c.danger
                    } else {
                        c.warning
                    }),
                ),
            )
            .child(
                text(m.text.clone())
                    .font(ty::compact())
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

            // Vue `ConversationTranscript.vue:59-60,84-94` & `BotChat.vue:68-89`:
            // Failed send keeps the bubble borderless (NO red stroke); status & Retry sit below.
            let bubble_opacity = if pending {
                0.50
            } else if hooks.bot_bubbles && failure.is_some() {
                0.60
            } else {
                1.0
            };

            let mut bubble = col()
                .min_w(0.0)
                .max_w(if mobile { 300.0 } else { 540.0 })
                .px(14.0)
                .py(8.5)
                .continuous_corners()
                .fill(if hooks.bot_bubbles {
                    c.bot_user_bubble
                } else {
                    c.muted
                })
                .opacity(bubble_opacity)
                .child(
                    text(m.text.clone())
                        .font(ty::body())
                        .color(c.primary)
                        .wrap_anywhere()
                        .selectable(true),
                );
            bubble = if hooks.bot_bubbles {
                bubble.corners([r::BOT_BUBBLE, r::BOT_BUBBLE, r::MD, r::BOT_BUBBLE])
            } else {
                bubble.radius(r::XL)
            };

            let mut stack = col()
                .w_full()
                .min_w(0.0)
                .max_w(if mobile { 300.0 } else { 540.0 })
                .gap(4.0)
                .items_end()
                .child(bubble);

            if let Some(error) = failure {
                let on_retry = hooks.on_retry_send;
                stack = stack.child(
                    row()
                        .key(format!("{p}send-failed-{}", m.id))
                        .w_full()
                        .min_w(0.0)
                        .justify_end()
                        .gap(6.0)
                        .px(2.0)
                        .center_y()
                        .child(icon(&icons::WARNING, 12.0).color(c.danger))
                        .child(
                            text("Not sent")
                                .font(ty::caption_medium())
                                .color(c.danger)
                                .single_line(),
                        )
                        .children((!error.is_empty()).then(|| {
                            text(error)
                                .font(ty::caption())
                                .color(c.danger)
                                .shrink()
                                .min_w(0.0)
                                .truncate()
                        }))
                        .child(retry_button(p, m.id.clone(), hooks.bot_bubbles, on_retry)),
                );
            } else if pending {
                stack = stack.child(
                    row()
                        .key(format!("{p}send-pending-{}", m.id))
                        .gap(5.0)
                        .px(2.0)
                        .center_y()
                        .child(
                            text("Sending…")
                                .font(ty::caption())
                                .color(c.text_muted)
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
                .child(stack)
        }
        _ => {
            let md = Markdown::new(&m.text)
                .streaming(m.streaming)
                .selectable(true)
                .scroll_wide(true)
                .wrap_anywhere(true)
                .render(md_style);

            let content = if hooks.bot_bubbles {
                col()
                    .min_w(0.0)
                    .max_w(if mobile { 300.0 } else { 580.0 })
                    .px(14.0)
                    .py(9.0)
                    .corners([r::BOT_BUBBLE, r::BOT_BUBBLE, r::BOT_BUBBLE, r::MD])
                    .continuous_corners()
                    .fill(c.composer_bg)
                    .child(md)
            } else {
                md
            };

            let mut body = col()
                .key(format!("{p}row-{}", m.id))
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .streaming(m.streaming)
                .child(content);
            if hooks.show_working_dot && m.streaming {
                body = body.child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::STATUS_RING_WORKING, 14.0).color(c.text_soft))
                        .child(
                            text("Working…")
                                .font(ty::caption())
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
    bot_style: bool,
    on_retry: fn(&mut AppState, &str),
) -> El {
    let c = theme::c();
    row()
        .key(format!("{prefix}send-retry-{message_id}"))
        .role("button")
        .label("Retry sending")
        .focusable(true)
        .h(22.0)
        .px(6.0)
        .radius(r::MD)
        .continuous_corners()
        .center()
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.96)
        .on_press(move |st: &mut AppState| on_retry(st, &message_id))
        .child(
            text("Retry")
                .font(ty::caption_medium())
                .color(if bot_style { c.primary } else { c.danger })
                .single_line(),
        )
}

fn copy_button(key: String, content: String, label: &str) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .focusable(true)
        .w(24.0)
        .h(24.0)
        .radius(r::TAB)
        .center()
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .press_scale(0.94)
        .on_press_tx(move |_st: &mut AppState, tx: &mut rune::Tx| {
            tx.copy(content.clone());
        })
        .child(icon(&icons::COPY, 12.0).color(c.text_muted))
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
