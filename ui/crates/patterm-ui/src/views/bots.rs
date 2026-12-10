//! Bots & Assistant grouped chat.
//!
//! Harry's approved design (8 Dec): no avatar beside individual messages,
//! consecutive assistant/tool rows group into one quiet disclosure, user turns
//! sit right-aligned in subtle zinc bubbles, and failed optimistic sends carry
//! an inline Retry. The bot picker is a plain list function so the desktop
//! sidebar and mobile F5's bot-picker sheet can embed the very same rows.

use rune::{Color, Cx, El, GrowthSpec, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Kit, Loader, TextArea};
use rune_theme_opencode::icons::GLOBE;

use crate::components::transcript::{self, SendDelivery, TranscriptHooks, TranscriptItem};
use crate::ds::{r, sz, ty};
use crate::state::bots::SendState;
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
        .focusable(true)
        .w_full()
        .min_h(52.0)
        .px(8.0)
        .py(8.0)
        .gap(10.0)
        .items_center()
        .radius(r::TAB)
        .continuous_corners()
        .fill(if selected { c.row_active } else { rune::Color::TRANSPARENT })
        .hover_fill(if selected { c.row_active } else { c.muted.alpha(0.50) })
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
                                .font(if selected {
                                    ty::ui_control()
                                } else {
                                    ty::body()
                                })
                                .color(c.primary)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(bot.host.as_ref().map(|host| {
                            text(host.clone())
                                .font(ty::host_badge())
                                .color(c.text_muted_80)
                                .single_line()
                        })),
                )
                .child(
                    text(line)
                        .font(ty::compact())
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
                .then(|| icon(&icons::QUESTION_MARK, 14.0).color(c.warning)),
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

    let composer = composer(k, &s.bots.composer, bot, working, mobile);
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
        .focusable(true)
        .w(44.0)
        .h(44.0)
        .radius(r::LG)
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

/// Bot chat composer matching Vue `BotChat.vue:236-320` & Penpot Page 04:
/// external 40px circular `+` button + `rounded-[22px]` pill field (`border-foreground/[0.07]`)
/// with a single 32px circular Send/Stop slot on the right.
fn composer(k: &Kit, draft: &rune::TextEdit, bot: &BotItem, working: bool, mobile: bool) -> El {
    let c = theme::c();
    let placeholder = format!("Message {}…", bot.name);

    let attach_btn = row()
        .key("bot-attach-btn")
        .role("button")
        .label("Attach file")
        .help("Attach")
        .focusable(true)
        .w(40.0)
        .h(40.0)
        .radius(r::FULL)
        .center()
        .fill(c.composer_bg)
        .hover_fill(c.muted)
        .press_fill(c.muted_hover)
        .press_scale(0.95)
        .child(icon(&icons::PLUS, 18.0).color(c.text_muted));

    let action_btn = if working {
        row()
            .key("bot-stop-btn")
            .role("button")
            .label("Stop bot")
            .focusable(true)
            .w(32.0)
            .h(32.0)
            .radius(r::FULL)
            .center()
            .fill(c.muted)
            .hover_fill(c.muted_hover)
            .press_scale(0.94)
            .child(icon(&icons::STOP, 14.0).color(c.primary))
    } else {
        row()
            .key("bot-send-btn")
            .role("button")
            .label("Send message")
            .focusable(true)
            .w(32.0)
            .h(32.0)
            .radius(r::FULL)
            .center()
            .fill(c.primary)
            .hover_brightness(0.92)
            .press_scale(0.94)
            .on_press(|st: &mut AppState| st.send_bot_message())
            .child(icon(&icons::ARROW_UP, 16.0).color(c.primary_fg))
    };

    let field = row()
        .key("bot-composer-card")
        .grow(1.0)
        .min_w(0.0)
        .min_h(44.0)
        .pl(14.0)
        .pr(6.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .fill(c.composer_bg)
        .border(1.0, c.border_subtle)
        .radius(r::BOT_COMPOSER)
        .continuous_corners()
        .child(
            col().grow(1.0).min_w(0.0).child(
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
        .child(action_btn);

    row()
        .key("bot-composer-wrap")
        .w_full()
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .px(if mobile { 10.0 } else { 22.0 })
        .pb(if mobile { 10.0 } else { 14.0 })
        .pt(4.0)
        .gap(8.0)
        .items_end()
        .child(attach_btn)
        .child(field)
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

    let items: Vec<TranscriptItem<'_>> = messages
        .iter()
        .map(|msg| {
            let send = match msg.send {
                SendState::Sent => SendDelivery::Sent,
                SendState::Pending => SendDelivery::Pending,
                SendState::Failed => {
                    SendDelivery::Failed(msg.error.as_deref().unwrap_or("Send failed"))
                }
            };
            TranscriptItem {
                row: &msg.row,
                send,
            }
        })
        .collect();

    transcript::render_grouped(
        &items,
        &s.bots.expanded_rows,
        md_style,
        mobile,
        TranscriptHooks {
            key_prefix: "bot-",
            show_working_dot: false,
            bot_bubbles: true,
            on_toggle_expand: toggle_bot_row,
            on_retry_send: AppState::retry_bot_message,
        },
    )
}

fn toggle_bot_row(st: &mut AppState, key: &str) {
    if !st.bots.expanded_rows.remove(key) {
        st.bots.expanded_rows.insert(key.to_owned());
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
