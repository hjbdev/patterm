//! Bots & Assistant grouped chat.
//!
//! Harry's approved design (8 Dec): no avatar beside individual messages,
//! consecutive assistant/tool rows group into one quiet disclosure, user turns
//! sit right-aligned in subtle zinc bubbles, and failed optimistic sends carry
//! an inline Retry. The bot picker is a plain list function so the desktop
//! sidebar and mobile F5's bot-picker sheet can embed the very same rows.

use patterm_protocol::conversation::{MessageKind, Role};
use rune::{Color, Cx, El, GrowthSpec, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Kit, Loader, Markdown, TextArea};
use rune_theme_opencode::icons::GLOBE;

use crate::motion;
use crate::state::bots::{BotMessage, SendState};
use crate::state::{AppState, BotItem};
use crate::theme::{self, icons};

const PICKER_W: f32 = 236.0;

pub fn view(s: &AppState, k: &Kit, _cx: &mut Cx<AppState>, mobile: bool) -> El {
    let c = theme::c();

    let chat = s.bots.selected().map(|bot| chat_pane(s, k, bot, mobile));

    if mobile {
        let show_picker = s.bots.picker_open || s.bots.selected().is_none();
        return col()
            .key("bots-mobile")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .w_full()
            .h_full()
            .fill(c.surface)
            .child(if show_picker {
                picker_pane(s, k, true)
            } else {
                chat.unwrap_or_else(|| picker_pane(s, k, true))
            });
    }

    row()
        .key("bots-desktop")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(picker_pane(s, k, false))
        .child(el().w(1.0).h_full().fill(c.border_shell))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .h_full()
                .children(chat),
        )
}

// ---------------------------------------------------------------------------
// Bot picker (shared by the desktop pane, the Bots view and mobile sheets)
// ---------------------------------------------------------------------------

/// The bot list as rows, ready to drop into any column or bottom sheet.
pub fn bot_picker_list(s: &AppState) -> Vec<El> {
    let k = theme::patterm_kit();
    s.bots
        .bots
        .iter()
        .map(|bot| bot_picker_row(s, &k, bot))
        .collect()
}

fn picker_pane(s: &AppState, _k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let items = bot_picker_list(s);

    let body = if s.bots.bots.is_empty() {
        col()
            .grow(1.0)
            .w_full()
            .center()
            .padding(20.0)
            .gap(6.0)
            .child(
                text(if s.bots.loading {
                    "Loading bots..."
                } else {
                    "No bots yet"
                })
                .font(TextStyle::new(13.5, 460.0).lh(19.0))
                .color(c.text_muted),
            )
            .children(s.bots.error.as_ref().map(|error| {
                text(error.clone())
                    .font(TextStyle::new(12.5, 400.0).lh(18.0))
                    .color(c.danger)
                    .wrap()
            }))
    } else {
        col()
            .key("bots-picker-scroll")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .gap(2.0)
            .scroll(ScrollSpec::default())
            .children(items)
    };

    let mut pane = col()
        .key(if mobile {
            "bots-picker-mobile"
        } else {
            "bots-picker-desktop"
        })
        .min_w(0.0);
    pane = if mobile {
        pane.w_full()
    } else {
        pane.w(PICKER_W)
    };
    pane.h_full()
        .min_h(0.0)
        .px(if mobile { 10.0 } else { 8.0 })
        .py(10.0)
        .gap(8.0)
        .fill(c.surface)
        .child(
            row()
                .w_full()
                .px(4.0)
                .pt(if mobile { 4.0 } else { 2.0 })
                .pb(2.0)
                .gap(8.0)
                .center_y()
                .child(
                    text("Bots")
                        .font(TextStyle::new(13.0, 600.0).lh(18.0))
                        .color(c.text_muted)
                        .grow(1.0),
                )
                .children((s.bots.bots.len() > 0).then(|| {
                    text(format!("{}", s.bots.bots.len()))
                        .font(TextStyle::new(12.0, 500.0).lh(15.0))
                        .color(c.text_faint)
                        .single_line()
                })),
        )
        .child(body)
}

fn bot_picker_row(s: &AppState, k: &Kit, bot: &BotItem) -> El {
    let c = theme::c();
    let selected = s.bots.selected_bot_id.as_deref() == Some(bot.id.as_str());
    let working = s.bots.is_working(bot);
    let id = bot.id.clone();
    let key = format!("bot-pick-{}", bot.id);
    let line = if working {
        "Working...".to_owned()
    } else if bot.activity == "permission" || bot.activity == "question" {
        "Needs you".to_owned()
    } else if bot.activity == "dead" {
        "Stopped".to_owned()
    } else {
        bot.scope_label.clone()
    };

    row()
        .key(key)
        .role("button")
        .label(format!("Open {}", bot.name))
        .w_full()
        .min_h(52.0)
        .px(8.0)
        .py(8.0)
        .gap(10.0)
        .items_center()
        .radius(10.0)
        .continuous_corners()
        .fill(if selected { c.row_active } else { c.surface })
        .hover_fill(if selected { c.row_active } else { c.row_hover })
        .press_fill(c.row_active)
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            st.select_bot(&id);
        })
        .child(bot_avatar(k, bot, 26.0, working && !selected))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(bot.name.clone())
                                .font(
                                    TextStyle::new(14.0, if selected { 550.0 } else { 460.0 })
                                        .lh(19.0),
                                )
                                .color(c.primary)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(bot.host.as_ref().map(|host| {
                            text(host.clone())
                                .font(TextStyle::new(11.5, 400.0).lh(15.0))
                                .color(c.text_faint)
                                .single_line()
                        })),
                )
                .child(
                    text(line)
                        .font(TextStyle::new(12.5, 400.0).lh(16.0))
                        .color(
                            if bot.activity == "permission" || bot.activity == "question" {
                                c.warning
                            } else {
                                c.text_muted
                            },
                        )
                        .truncate(),
                ),
        )
        .children(
            (bot.activity == "permission" || bot.activity == "question")
                .then(|| el().w(7.0).h(7.0).radius(3.5).fill(c.warning)),
        )
}

// ---------------------------------------------------------------------------
// Conversation pane
// ---------------------------------------------------------------------------

fn chat_pane(s: &AppState, k: &Kit, bot: &BotItem, mobile: bool) -> El {
    let c = theme::c();
    let md_style = theme::patterm_markdown_style(k);
    let working = s.bots.is_working(bot);
    let h_pad = if mobile { 12.0 } else { 22.0 };

    let header = chat_header(s, k, bot, mobile, working, h_pad);
    let transcript = col()
        .key("bot-transcript-scroll")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::stick_bottom())
        .child(
            col()
                .key("bot-transcript-col")
                .w_full()
                .max_w(820.0)
                .self_center()
                .px(h_pad)
                .pt(10.0)
                .pb(24.0)
                .gap(16.0)
                .animated_changes()
                .growth(GrowthSpec::default())
                .children(transcript_body(s, &md_style, mobile))
                .children(working.then(|| working_indicator(k))),
        );

    let composer = composer(k, &s.bots.composer, bot, mobile);
    let mut pane = col()
        .key("bot-chat-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(header)
        .child(transcript);
    if !bot.enabled
        || (!bot.remote && bot.process_id.is_none() && s.conn != crate::state::ConnState::Demo)
    {
        pane = pane.child(stopped_notice(bot));
    }
    pane.child(composer)
}

fn chat_header(
    s: &AppState,
    k: &Kit,
    bot: &BotItem,
    mobile: bool,
    working: bool,
    h_pad: f32,
) -> El {
    let c = theme::c();

    let mut identity = row()
        .key("bot-header-identity")
        .w_full()
        .gap(10.0)
        .items_center();
    if mobile {
        identity = identity.child(back_to_picker());
    }
    identity = identity.child(bot_avatar(k, bot, 30.0, working)).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(bot.name.clone())
                            .font(TextStyle::new(15.5, 580.0).lh(20.0))
                            .color(c.primary)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .children(bot.host.as_ref().map(|host| {
                        text(host.clone())
                            .font(TextStyle::new(12.5, 400.0).lh(17.0))
                            .color(c.text_muted)
                            .single_line()
                    })),
            )
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(theme::status_dot(&bot.activity))
                    .child(
                        text(if working {
                            format!("Working across {}", bot.scope_label.to_lowercase())
                        } else {
                            bot.scope_label.clone()
                        })
                        .font(TextStyle::new(12.5, 400.0).lh(16.0))
                        .color(c.text_muted)
                        .truncate(),
                    ),
            ),
    );

    let mut actions = row().gap(6.0).center_y();
    if bot.assistant {
        actions = actions.child(scope_badge());
    }
    actions = actions.child(meta_pill(bot));

    // A phone keeps the identity on its own line; chips sit beneath it so a
    // long bot name and its model pill never fight for the same 390pt.
    let header_body = if mobile {
        col().w_full().min_w(0.0).gap(6.0).child(identity).child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(spacer())
                .child(actions),
        )
    } else {
        identity.child(spacer()).child(actions)
    };

    col()
        .key("bot-header")
        .w_full()
        .px(h_pad)
        .pt(if mobile { 6.0 } else { 14.0 })
        .pb(10.0)
        .gap(8.0)
        .fill(c.surface)
        .child(header_body)
        .children(s.bots.error.as_ref().map(|error| {
            text(error.clone())
                .font(TextStyle::new(12.5, 400.0).lh(18.0))
                .color(c.danger)
                .wrap()
        }))
}

fn back_to_picker() -> El {
    let c = theme::c();
    row()
        .key("bot-back")
        .role("button")
        .label("Back to bots")
        .w(38.0)
        .h(38.0)
        .radius(9.0)
        .continuous_corners()
        .center()
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.95)
        .on_press_tx(|st: &mut AppState, tx| {
            tx.instant();
            st.show_bot_picker();
        })
        .child(icon(&icons::ARROW_LEFT, 18.0).color(c.text_soft))
}

fn bot_avatar(k: &Kit, bot: &BotItem, size: f32, ring: bool) -> El {
    let c = theme::c();
    let tint = accent_tint(bot.accent);
    let outer = if ring { size + 7.0 } else { size };

    let mut stack = col().w(outer).h(outer).center();
    if ring {
        stack = stack.child(
            Loader::new()
                .size(outer)
                .color(c.primary.alpha(0.7))
                .period(2.2)
                .build(k)
                .a11y_hidden()
                .absolute(0.0, 0.0),
        );
    }
    stack.child(
        col()
            .w(size)
            .h(size)
            .radius(size / 2.0)
            .continuous_corners()
            .center()
            .fill(tint.alpha(0.16))
            .border(1.0, tint.alpha(0.5))
            .child(
                text(bot.initial.clone())
                    .font(TextStyle::new(size * 0.42, 640.0).lh(size * 0.5))
                    .color(tint)
                    .single_line(),
            ),
    )
}

fn accent_tint(index: usize) -> Color {
    let palette = [
        "#93c5fd", "#c4b5fd", "#f9a8d4", "#fcd34d", "#86efac", "#67e8f9",
    ];
    rune::color::hex(palette[index % palette.len()]).expect("valid accent hex")
}

fn meta_pill(bot: &BotItem) -> El {
    let c = theme::c();
    let label = bot.model.clone().unwrap_or_else(|| bot.harness.clone());
    row()
        .h(23.0)
        .px(7.0)
        .gap(5.0)
        .radius(7.0)
        .continuous_corners()
        .center_y()
        .fill(c.chip_bg)
        .child(icon(icons::harness_icon(&bot.harness), 11.5).color(c.text_muted))
        .child(
            text(label)
                .font(TextStyle::new(11.5, 470.0).lh(15.0))
                .color(c.text_soft)
                .single_line(),
        )
}

fn scope_badge() -> El {
    let c = theme::c();
    row()
        .h(23.0)
        .px(7.0)
        .gap(4.0)
        .radius(7.0)
        .continuous_corners()
        .center_y()
        .fill(c.chip_bg)
        .child(icon(&GLOBE, 11.5).color(c.text_muted))
        .child(
            text("All projects")
                .font(TextStyle::new(11.5, 470.0).lh(15.0))
                .color(c.text_muted)
                .single_line(),
        )
}

fn stopped_notice(bot: &BotItem) -> El {
    let c = theme::c();
    row()
        .key("bot-stopped")
        .w_full()
        .px(22.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .fill(c.warning.alpha(0.08))
        .border_sides([1.0, 0.0, 0.0, 0.0], c.warning.alpha(0.22))
        .child(icon(&icons::WARNING, 14.0).color(c.warning))
        .child(
            text(format!(
                "{} isn't running. Start it from Settings > Bots to continue this conversation.",
                bot.name
            ))
            .font(TextStyle::new(12.5, 440.0).lh(18.0))
            .color(c.text_muted)
            .grow(1.0)
            .min_w(0.0)
            .wrap(),
        )
}

fn working_indicator(k: &Kit) -> El {
    let c = theme::c();
    row()
        .key("bot-working")
        .gap(8.0)
        .center_y()
        .padding(2.0)
        .child(Loader::new().size(14.0).color(c.text_muted).build(k))
        .child(
            text("Working...")
                .font(TextStyle::new(12.5, 440.0).lh(16.0))
                .color(c.text_muted)
                .single_line(),
        )
}

fn composer(k: &Kit, draft: &rune::TextEdit, bot: &BotItem, mobile: bool) -> El {
    let c = theme::c();
    let placeholder = format!("Message {}...", bot.name);

    let card = col()
        .key("bot-composer-card")
        .w_full()
        .fill(c.composer_bg)
        .border(1.0, c.border_subtle)
        .radius(16.0)
        .continuous_corners()
        .shadow(2.0, 12.0, Color::BLACK.alpha(0.35))
        .child(
            col().w_full().px(8.0).pt(6.0).pb(2.0).child(
                TextArea::new(draft)
                    .plain()
                    .placeholder(placeholder)
                    .label("Message bot")
                    .width(None)
                    .auto_grow(1, 6)
                    .on_edit(|st: &mut AppState| &mut st.bots.composer)
                    .on_submit(|st: &mut AppState, _| st.send_bot_message())
                    .build(k),
            ),
        )
        .child(
            row()
                .key("bot-composer-bar")
                .w_full()
                .px(10.0)
                .pb(8.0)
                .pt(2.0)
                .gap(6.0)
                .center_y()
                .child(
                    text(format!("To {}", bot.name))
                        .font(TextStyle::new(12.0, 440.0).lh(16.0))
                        .color(c.text_faint)
                        .single_line(),
                )
                .child(spacer())
                .child(
                    row()
                        .key("bot-send-btn")
                        .role("button")
                        .label("Send message")
                        .w(32.0)
                        .h(32.0)
                        .radius(16.0)
                        .center()
                        .fill(c.primary)
                        .hover_brightness(0.92)
                        .press_scale(0.94)
                        .on_press(|st: &mut AppState| st.send_bot_message())
                        .child(icon(&icons::ARROW_UP, 16.0).color(c.primary_fg)),
                ),
        );

    col()
        .key("bot-composer-wrap")
        .w_full()
        .max_w(820.0)
        .self_center()
        .px(if mobile { 10.0 } else { 22.0 })
        .pb(if mobile { 10.0 } else { 14.0 })
        .pt(4.0)
        .child(card)
}

// ---------------------------------------------------------------------------
// Transcript
// ---------------------------------------------------------------------------

fn transcript_body(s: &AppState, md_style: &rune_kit::MarkdownStyle, mobile: bool) -> Vec<El> {
    let c = theme::c();
    let messages = s.bots.messages();

    if messages.is_empty() {
        let (label, color) = if s.bots.loading {
            ("Loading conversation...".to_owned(), c.text_muted)
        } else if let Some(error) = &s.bots.error {
            (error.clone(), c.danger)
        } else {
            ("No messages yet".to_owned(), c.text_muted)
        };
        return vec![
            col().key("bot-empty").w_full().py(40.0).center().child(
                text(label)
                    .font(TextStyle::new(13.5, 440.0).lh(19.0))
                    .color(color)
                    .wrap(),
            ),
        ];
    }

    let mut out = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        let kind = messages[i].row.kind;
        let sent = messages[i].send == SendState::Sent;
        if sent && (kind == MessageKind::Tool || kind == MessageKind::Reasoning) {
            let start = i;
            while i < messages.len()
                && messages[i].send == SendState::Sent
                && (messages[i].row.kind == MessageKind::Tool
                    || messages[i].row.kind == MessageKind::Reasoning)
            {
                i += 1;
            }
            let slice = &messages[start..i];
            if slice.len() == 1 {
                out.push(render_tool_row(s, &slice[0].row, false));
            } else {
                out.push(render_tool_group(s, slice));
            }
            continue;
        }

        out.push(render_message(s, &messages[i], md_style, mobile));
        i += 1;
    }
    out
}

fn render_tool_group(s: &AppState, rows: &[BotMessage]) -> El {
    let c = theme::c();
    let group_key = format!("bot-grp-{}", rows[0].row.id);
    let open = s.bots.expanded_rows.contains(&group_key);

    let tool_count = rows
        .iter()
        .filter(|m| m.row.kind == MessageKind::Tool)
        .count();
    let label = if tool_count > 0 {
        let names: Vec<String> = rows
            .iter()
            .filter(|m| m.row.kind == MessageKind::Tool)
            .filter_map(|m| m.row.title.clone().or_else(|| m.row.tool_name.clone()))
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

    let hdr_key = format!("bot-hdr-{group_key}");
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
            toggle_bot_row(st, &toggle_key);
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

    let steps_key = format!("bot-steps-{group_key}");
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
                .children(rows.iter().map(|m| render_tool_row(s, &m.row, true))),
        );
    }
    container
}

fn render_tool_row(s: &AppState, message_row: &crate::state::ChatRow, nested: bool) -> El {
    let c = theme::c();
    let open = s.bots.expanded_rows.contains(&message_row.id);
    let toggle_key = message_row.id.clone();
    let hdr_key = format!("bot-tool-hdr-{}", message_row.id);
    let keep_hdr = hdr_key.clone();

    let title = message_row
        .title
        .clone()
        .or_else(|| message_row.tool_name.clone())
        .unwrap_or_else(|| "Tool".into());
    let target = message_row.tool_target.clone().unwrap_or_default();
    let has_detail = message_row.tool_command.is_some() || !message_row.text.trim().is_empty();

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
        .opacity(if open {
            1.0
        } else if nested {
            0.85
        } else {
            0.62
        })
        .hover_fill(c.row_hover)
        .on_press_tx(move |st: &mut AppState, tx| {
            toggle_bot_row(st, &toggle_key);
            tx.keep_on_screen(&keep_hdr);
        })
        .child(
            text(title)
                .font(TextStyle::new(13.0, 460.0).lh(18.0))
                .color(if message_row.tool_failed {
                    c.danger
                } else {
                    c.primary
                })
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
            .key(format!("bot-tool-{}", message_row.id))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(header),
    );

    if open && has_detail {
        let mut block = col()
            .key(format!("bot-tool-block-{}", message_row.id))
            .w_full()
            .min_w(0.0)
            .radius(10.0)
            .continuous_corners()
            .fill(c.tool_block_bg)
            .border(1.0, c.border_subtle);

        if let Some(command) = &message_row.tool_command {
            let has_out = !message_row.text.trim().is_empty();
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
                    text(command.clone())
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

        if !message_row.text.trim().is_empty() {
            block = block.child(
                text(cap_lines(&message_row.text, 18))
                    .w_full()
                    .px(12.0)
                    .py(8.0)
                    .font(TextStyle::new(12.5, 400.0).mono().lh(19.0))
                    .color(if message_row.tool_failed {
                        c.danger
                    } else {
                        c.text_muted
                    })
                    .wrap()
                    .selectable(true),
            );
        }

        container = container.child(block);
    }

    container
}

fn render_message(
    _s: &AppState,
    message: &BotMessage,
    md_style: &rune_kit::MarkdownStyle,
    mobile: bool,
) -> El {
    let c = theme::c();
    let row_model = &message.row;

    match row_model.kind {
        MessageKind::Notice => row()
            .key(format!("bot-row-{}", row_model.id))
            .w_full()
            .min_w(0.0)
            .py(2.0)
            .gap(6.0)
            .items_start()
            .arrives_whole()
            .child(col().pt(2.0).child(icon(&icons::WARNING, 13.0).color(
                if row_model.tool_failed {
                    c.danger
                } else {
                    c.warning
                },
            )))
            .child(
                text(row_model.text.clone())
                    .font(TextStyle::new(12.5, 400.0).lh(18.0))
                    .color(if row_model.tool_failed {
                        c.danger
                    } else {
                        c.text_muted
                    })
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap()
                    .selectable(true),
            ),
        _ if row_model.role == Role::User => {
            let failed = message.send == SendState::Failed;
            let pending = message.send == SendState::Pending;
            let id = row_model.id.clone();
            let mut text_bubble = col()
                .min_w(0.0)
                .max_w(if mobile { 292.0 } else { 520.0 })
                .px(14.0)
                .py(9.5)
                .radius(14.0)
                .continuous_corners()
                .fill(c.muted)
                .opacity(if pending { 0.6 } else { 1.0 })
                .child(
                    text(row_model.text.clone())
                        .font(TextStyle::new(14.0, 400.0).lh(21.0))
                        .color(c.primary)
                        .wrap_anywhere()
                        .selectable(true),
                );
            if failed {
                text_bubble = text_bubble.border(1.0, c.danger.alpha(0.4));
            }

            let mut bubble = col()
                .key(format!("bot-row-{}", row_model.id))
                .w_full()
                .min_w(0.0)
                .items_end()
                .arrives_whole()
                .child(text_bubble);
            if failed {
                bubble = bubble.child(
                    col()
                        .key(format!("bot-send-status-{}", row_model.id))
                        .items_end()
                        .gap(5.0)
                        .pt(6.0)
                        .child(
                            text(
                                message
                                    .error
                                    .clone()
                                    .unwrap_or_else(|| "Send failed".into()),
                            )
                            .font(TextStyle::new(12.0, 400.0).lh(16.0))
                            .color(c.danger)
                            .max_w(if mobile { 292.0 } else { 520.0 })
                            .wrap(),
                        )
                        .child(retry_button(id)),
                );
            } else if pending {
                bubble = bubble.child(
                    text("Sending...")
                        .pt(5.0)
                        .font(TextStyle::new(12.0, 400.0).lh(16.0))
                        .color(c.text_faint)
                        .single_line(),
                );
            }
            bubble
        }
        _ => col()
            .key(format!("bot-row-{}", row_model.id))
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .streaming(row_model.streaming)
            .child(
                Markdown::new(&row_model.text)
                    .streaming(row_model.streaming)
                    .selectable(true)
                    .scroll_wide(true)
                    .wrap_anywhere(true)
                    .render(md_style),
            ),
    }
}

fn retry_button(message_id: String) -> El {
    let c = theme::c();
    row()
        .key(format!("bot-retry-{message_id}"))
        .role("button")
        .label("Retry sending")
        .h(24.0)
        .px(9.0)
        .gap(4.0)
        .radius(6.0)
        .continuous_corners()
        .center_y()
        .fill(c.danger.alpha(0.14))
        .hover_fill(c.danger.alpha(0.22))
        .press_scale(0.96)
        .on_press(move |st: &mut AppState| st.retry_bot_message(&message_id))
        .child(icon(&icons::RESET, 12.0).color(c.danger))
        .child(
            text("Retry")
                .font(TextStyle::new(12.0, 520.0).lh(15.0))
                .color(c.danger)
                .single_line(),
        )
}

fn toggle_bot_row(st: &mut AppState, key: &str) {
    if !st.bots.expanded_rows.remove(key) {
        st.bots.expanded_rows.insert(key.to_owned());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_lists_every_demo_bot() {
        let state = AppState::demo();
        let rows = bot_picker_list(&state);
        assert_eq!(rows.len(), state.bots.bots.len());
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn accent_palette_is_stable_and_bounded() {
        assert_eq!(accent_tint(0), accent_tint(6));
        for index in 0..12 {
            let _ = accent_tint(index);
        }
    }
}
